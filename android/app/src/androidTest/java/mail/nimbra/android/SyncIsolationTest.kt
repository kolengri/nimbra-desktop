package mail.nimbra.android

import android.net.Uri
import android.view.ContextThemeWrapper
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.device_sync.MailboxLink
import uniffi.device_sync.SyncException
import uniffi.device_sync.SyncScope
import uniffi.nimbra_ffi.Account
import uniffi.nimbra_ffi.AccountKind
import uniffi.nimbra_ffi.Engine
import uniffi.nimbra_ffi.EngineConfig
import uniffi.nimbra_ffi.SecretException
import uniffi.nimbra_ffi.SecretStore
import uniffi.nimbra_ffi.NimbraException
import uniffi.nimbra_ffi.MailServer
import uniffi.nimbra_ffi.MailServers
import uniffi.nimbra_ffi.ServerSecurity

@RunWith(AndroidJUnit4::class)
class SyncIsolationTest {
    private val store = MemoryStore()

    @Test fun pickerClickKeepsDisplayedIdentityAfterARefreshRemovesThatRow() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        instrumentation.runOnMainSync {
            val first = Account("a", "first@example.invalid", AccountKind.IMAP, true)
            val second = Account("b", "second@example.invalid", AccountKind.IMAP, false)
            val live = mutableListOf(first, second)
            val context = ContextThemeWrapper(instrumentation.targetContext, android.R.style.Theme_Material)
            var selected: String? = null
            val dialog = mailboxPicker(context, live) { selected = it }
            dialog.create()
            val rows = dialog.listView
            assertEquals(second.email, rows.adapter.getItem(1))
            live.removeAt(1)
            rows.performItemClick(rows.adapter.getView(1, null, rows), 1, 1)
            assertEquals(second.id, selected)
            assertNull(live.firstOrNull { it.id == selected })
        }
    }

    @Test fun interruptedSwitchNeverReportsTheOldOrPartiallyAppliedOwner() {
        fun origin() = PortableSettingsOrigin(store)
        val first = SyncScope("https://one.invalid", "user-a")
        val second = first.copy(userId = "user-b")
        val third = first.copy(project = "https://two.invalid")
        assertNull(origin().lastSettled())
        origin().begin(first)
        assertNull(origin().lastSettled())
        origin().settle(first)
        assertEquals(first, origin().lastSettled())
        origin().begin(second)
        // A fresh worker after a crash or sign-out must request restore-only reconciliation.
        assertNull(origin().lastSettled())
        origin().begin(first)
        assertNull(origin().lastSettled())
        origin().settle(first)
        assertNotEquals(third, origin().lastSettled())
        origin().begin(third)
        origin().settle(third)
        assertEquals(third, origin().lastSettled())
    }

    @Test fun callbackRequiresTheCurrentBrowserAttemptAcrossRecreation() {
        val auth = "test-project"
        fun controller() = ProviderReturn(store, auth) { }
        fun session(user: String) {
            controller().beforeSessionChange(user)
            val value = JSONObject().put("user", JSONObject().put("id", user))
            store.set(auth, WORKSPACE_SESSION, value.toString().toByteArray())
        }
        fun proof(user: String, attempt: String) {
            val value = JSONObject().put("user", user).put("attempt", attempt)
                .put("resource", "mail").put("provider", "google").put("expires", System.currentTimeMillis() + 590_000)
            controller().storePortalProof(value.toString())
        }
        fun url(attempt: String) = Uri.parse("https://accounts.google.com/o/oauth2/v2/auth?state=$attempt")
        fun callback(attempt: String, end: String): ProviderReturn.Completion {
            val uri = Uri.parse("${BuildConfig.PROVIDER_RETURN_SCHEME}://oauth/complete?resource=mail&provider=google&attempt=$attempt&$end")
            return checkNotNull(ProviderReturn.parse(uri))
        }
        val a = "a".repeat(43)
        val b = "b".repeat(43)
        val receipt = "r".repeat(43)
        session("first")
        assertEquals(BuildConfig.PROVIDER_RETURN_KIND, controller().begin("mail", "google").getString("kind"))
        proof("first", a)
        controller().bindBrowserAttempt(url(a))
        controller().begin("mail", "google")
        assertFalse(controller().accept(callback(a, "receipt=$receipt")))
        proof("first", b)
        assertTrue(runCatching { controller().bindBrowserAttempt(url(a)) }.isFailure)
        controller().bindBrowserAttempt(url(b))
        assertFalse(controller().accept(callback(a, "cancelled=1")))
        assertSame(JSONObject.NULL, controller().take())
        assertTrue(controller().accept(callback(b, "receipt=$receipt")))
        assertFalse(controller().accept(callback(b, "cancelled=1")))
        val result = controller().take() as JSONObject
        assertEquals(b, result.getString("attempt"))
        assertEquals(receipt, result.getString("receipt"))
        assertSame(JSONObject.NULL, controller().take())

        controller().begin("mail", "google")
        proof("first", a)
        controller().bindBrowserAttempt(url(a))
        session("second")
        session("first")
        assertFalse(controller().accept(callback(a, "cancelled=1")))
        controller().begin("mail", "google")
        proof("first", b)
        controller().bindBrowserAttempt(url(b))
        assertTrue(controller().accept(callback(b, "cancelled=1")))
        assertTrue((controller().take() as JSONObject).getBoolean("cancelled"))
    }

    @Test fun incompleteAndAmbiguousCallbacksAreRejected() {
        val base = "${BuildConfig.PROVIDER_RETURN_SCHEME}://oauth/complete?resource=calendar&provider=microsoft"
        val token = "x".repeat(43)
        val otherScheme = if (BuildConfig.DEBUG) "nimbrafork" else "nimbrafork-debug"
        assertNull(ProviderReturn.parse(Uri.parse(base.replaceBefore(":", otherScheme) + "&attempt=$token&cancelled=1")))
        for (query in listOf("receipt=$token", "attempt=x&cancelled=1",
                "attempt=$token&attempt=$token", "attempt=$token&receipt=$token&cancelled=1")) {
            assertNull(ProviderReturn.parse(Uri.parse("$base&$query")))
        }
    }

    @Test fun enrollmentRetriesReuseOnlyTheirOwnUnacknowledgedIds() {
        fun journal(scope: String) = EnrollmentJournal(store, SyncScope(scope.substringBefore('\n'), scope.substringAfter('\n')))
        fun proposed(scope: String) = journal(scope).prepare(listOf("local"), emptyList()).single().syncId
        val first = proposed("project-a\nuser-a")
        val second = proposed("project-a\nuser-b")
        assertNotEquals(first, second)
        assertNotEquals(first, proposed("project-b\nuser-a"))
        journal("project-a\nuser-a").acknowledge(listOf(MailboxLink(second, "local", 1, false)))
        assertEquals(first, proposed("project-a\nuser-a"))
        val links = listOf(MailboxLink(first, "local", 1, false))
        journal("project-a\nuser-a").acknowledge(links)
        val existing = journal("project-a\nuser-a").prepare(listOf("local"), links).single()
        assertEquals(first, existing.syncId)
        assertEquals(1L, existing.expectedRevision)
        assertNotEquals(first, proposed("project-a\nuser-a"))
        assertEquals(second, proposed("project-a\nuser-b"))
    }

    @Test fun onlyCredentialsRequestedByThePlannerReachTheProviderAndEachIsConsumedOnce() {
        val checked = mutableListOf<String>()
        val input = JSONArray().put(JSONObject().put("id", "one").put("password", "typed-a"))
            .put(JSONObject().put("id", "two").put("password", "typed-b"))
            .put(JSONObject().put("id", "already-acknowledged").put("password", "typed-c"))
        val source = Enrollment(input) { id, typed ->
            checked.add(id)
            check(id == "one")
            assertEquals("typed-a", typed)
            "normalized"
        }
        source.use { credentials ->
            assertEquals(3, credentials.ids.size)
            assertFalse(input.getJSONObject(0).has("password"))
            assertNull(credentials.appPassword("unselected"))
            assertTrue(checked.isEmpty())
            assertEquals("normalized", credentials.appPassword("one")?.forMailEngine())
            assertNull(credentials.appPassword("one"))
            assertTrue(runCatching { credentials.appPassword("two") }.exceptionOrNull() is SyncException.CredentialRejected)
            assertNull(credentials.appPassword("two"))
            assertEquals(listOf("one", "two"), checked)
        }
    }

    @Test fun nativeVerifierConnectsToTheSelectedImapServerAndKeepsSecretsUntouchedOnFailure() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = File(context.cacheDir, "enrollment-fixture").apply { mkdirs() }
        val id = "1234567890abcdef1234567890abcdef"
        val loopback = InetAddress.getByName("127.0.0.1")
        ServerSocket(0, 1, loopback).use { listener ->
            listener.soTimeout = 5000
            val server = JSONObject().put("host", "127.0.0.1").put("port", listener.localPort).put("security", "tls")
            val servers = JSONObject().put("username", "fixture").put("imap", server).put("smtp", server)
            val account = JSONObject().put("id", id).put("email", "fixture@example.invalid").put("servers", servers)
            File(dir, "settings.json").writeText(JSONObject().put("accounts", JSONArray().put(account)).toString())
            val thread = Executors.newSingleThreadExecutor()
            try {
                val tls = thread.submit<Int> { listener.accept().use { it.getInputStream().read() } }
                Engine(EngineConfig(null, null, null, false), dir.absolutePath, File(dir, "cache").absolutePath, store).use { engine ->
                    val entries = JSONArray().put(JSONObject().put("id", id).put("password", "test-only"))
                    val selected = MailServer("127.0.0.1", listener.localPort.toUShort(), ServerSecurity.TLS)
                    val connections = MailServers("fixture", selected, selected)
                    val email = "fixture@example.invalid"
                    assertTrue(runCatching {
                        engine.androidSyncVerifyEnrollment(id, "changed@example.invalid", connections, "test-only")
                    }.exceptionOrNull() is NimbraException.Invalid)
                    assertTrue(runCatching {
                        engine.androidSyncVerifyEnrollment(id, email, connections.copy(username = "changed"), "test-only")
                    }.exceptionOrNull() is NimbraException.Invalid)
                    Enrollment(entries) { localId, typed ->
                        engine.androidSyncVerifyEnrollment(localId, email, connections, typed)
                    }.use { passwords ->
                        assertTrue(runCatching { passwords.appPassword(id) }.exceptionOrNull() is SyncException.CredentialRejected)
                    }
                    assertEquals(22, tls.get(5, TimeUnit.SECONDS)) // TLS handshake record.
                    assertTrue(store.values.isEmpty())
                }
            } finally {
                thread.shutdownNow()
            }
        }
    }
}

internal class MemoryStore : SecretStore {
    val values = mutableMapOf<Pair<String, String>, ByteArray>()
    override fun get(service: String, account: String) =
        values[service to account]?.clone() ?: throw SecretException.NotFound()
    override fun set(service: String, account: String, secret: ByteArray) {
        values[service to account] = secret.clone()
        secret.fill(0)
    }
    override fun delete(service: String, account: String) {
        if (values.remove(service to account) == null) throw SecretException.NotFound()
    }
}
