package mail.nimbra.android

import android.app.Instrumentation
import android.content.ContextWrapper
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.ArrayDeque
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.nimbra_ffi.BrokerAccessException
import uniffi.nimbra_ffi.Engine

// The Rust engine fixes the data and cache paths for the lifetime of the test process.
internal fun newFixtureApplication(): MailApplication {
    val target = InstrumentationRegistry.getInstrumentation().targetContext
    val root = File(target.cacheDir, "instrumentation-engine")
    val context = object : ContextWrapper(target) {
        override fun getNoBackupFilesDir() = File(root, "data")
        override fun getCacheDir() = File(root, "cache")
    }
    val data = File(context.noBackupFilesDir, "mail").apply { mkdirs() }
    File(data, "settings.json").writeText("{}")
    return Instrumentation.newApplication(MailApplication::class.java, context) as MailApplication
}

@RunWith(AndroidJUnit4::class)
class BrokerReconnectTest {
    private val app = newFixtureApplication()
    private val api = MailApi()
    private val broker = AndroidMailBroker(app, api::call)

    @After fun closeEngine() {
        try {
            broker.disconnect()
            assertTrue(app.engine.flush())
        } finally {
            app.engine.close()
        }
    }

    @Test fun reconnectedMailboxAcceptsSignaturesOnlyForTheActiveNativeId() {
        signIn(FIRST)
        val engine = app.engine
        val staleId = engine.accounts().single().id
        assertEquals(staleId, addSignature(engine, staleId, "111111111111"))
        val original = engine.androidSyncSignatures(staleId)

        broker.disconnect()
        assertTrue(engine.accounts().isEmpty())
        signIn(SECOND)
        val active = engine.accounts().single()
        assertEquals(ADDRESS, active.email)
        assertNotEquals(staleId, active.id)
        val before = engine.androidSyncSignatures(active.id)

        assertNull(addSignature(engine, staleId, "222222222222"))
        assertEquals(original, engine.androidSyncSignatures(staleId))
        assertEquals(before, engine.androidSyncSignatures(active.id))
        assertEquals(active.id, addSignature(engine, active.id, "333333333333"))
        val installed = JSONObject(engine.androidSyncSignatures(active.id))
        assertEquals(1, installed.getJSONArray("items").length())
        assertEquals("333333333333", installed.getJSONArray("items").getJSONObject(0).getString("id"))
        assertEquals("333333333333", installed.getString("default_id"))
        assertEquals(original, engine.androidSyncSignatures(staleId))
    }

    @Test fun profileLookupAndFailedRefreshPreserveTheRejectedMailToken() {
        signIn(FIRST, SECOND)
        api.expect(FIRST, "mail", false, "refused")
        api.expect(SECOND, "mail", false, "refused")
        assertEquals("refused", token(FIRST, "mail"))
        assertEquals("refused", token(SECOND, "mail"))

        broker.rejectToken(FIRST, "different")
        assertEquals("refused", token(FIRST, "mail"))
        broker.rejectToken(FIRST, "refused")
        api.expect(FIRST, "profile", false, "profile-token")
        assertEquals("profile-token", token(FIRST, "profile"))
        assertEquals("refused", token(SECOND, "mail"))

        api.expect(FIRST, "mail", true, null)
        assertThrows(BrokerAccessException.Unavailable::class.java) { token(FIRST, "mail") }
        api.expect(FIRST, "mail", true, "refused")
        assertThrows(BrokerAccessException.Unavailable::class.java) { token(FIRST, "mail") }
        api.expect(FIRST, "mail", true, "replacement")
        assertEquals("replacement", token(FIRST, "mail"))
        broker.rejectToken(FIRST, "refused")
        assertEquals("replacement", token(FIRST, "mail"))
        broker.rejectToken(FIRST, "profile-token")
        assertEquals("replacement", token(FIRST, "mail"))
        api.expect(FIRST, "profile", true, "new-profile")
        assertEquals("new-profile", token(FIRST, "profile"))
        api.assertDrained()
    }

    @Test fun rejectionOfATokenSharedByBothAudiencesRefreshesEachIndependently() {
        signIn(FIRST)
        api.expect(FIRST, "mail", false, "shared")
        api.expect(FIRST, "profile", false, "shared")
        assertEquals("shared", token(FIRST, "mail"))
        assertEquals("shared", token(FIRST, "profile"))
        broker.rejectToken(FIRST, "shared")

        api.expect(FIRST, "profile", true, "new-profile")
        assertEquals("new-profile", token(FIRST, "profile"))
        api.expect(FIRST, "mail", true, "new-mail")
        assertEquals("new-mail", token(FIRST, "mail"))
        assertEquals("new-profile", token(FIRST, "profile"))
        assertEquals("new-mail", token(FIRST, "mail"))
        api.assertDrained()
    }

    private fun signIn(vararg ids: String) {
        api.ids = ids.toList()
        broker.applySession(JSONObject().put("userId", USER).put("accessToken", "fixture-session"))
    }

    private fun token(id: String, audience: String) = broker.token(id, audience, 6000uL)

    private fun addSignature(engine: Engine, account: String, id: String): String? {
        val edit = JSONObject().put("type", "add").put("cloud_id", SIGNATURE)
            .put("local_id", id).put("name", "Fixture").put("html", "<p>Fixture</p>")
        val request = JSONObject().put("address", ADDRESS).put("expected_account_id", account)
            .put("expected_local", JSONObject(engine.androidSyncSignatures(account)))
            .put("links", JSONArray()).put("edits", JSONArray().put(edit))
            .put("set_default", true).put("default_cloud_id", SIGNATURE)
        return engine.androidSyncApplySignatures(request.toString())?.let { JSONObject(it).getString("account_id") }
    }

    private data class Access(val id: String, val audience: String, val force: Boolean, val reply: String?)

    private class MailApi {
        var ids = emptyList<String>()
        private val expected = ArrayDeque<Access>()

        fun expect(id: String, audience: String, force: Boolean, reply: String?) {
            expected.add(Access(id, audience, force, reply))
        }

        fun assertDrained() = assertTrue("Expected another access request", expected.isEmpty())

        fun call(bearer: String, payload: JSONObject, deadlineMs: Int): JSONObject {
            assertEquals("fixture-session", bearer)
            assertTrue(deadlineMs > 0)
            if (payload.getString("action") == "mailboxes.list") {
                val mailboxes = ids.mapIndexed { index, id ->
                    val email = if (index == 0) ADDRESS else "other@example.invalid"
                    JSONObject().put("id", id).put("provider", "google").put("email", email)
                }
                return JSONObject().put("user_id", USER).put("mailboxes", JSONArray(mailboxes))
            }
            assertEquals("mailboxes.access", payload.getString("action"))
            val next = expected.poll() ?: throw AssertionError("Unexpected token request for " + payload.getString("audience"))
            assertEquals(next.id, payload.getString("id"))
            assertEquals(next.audience, payload.getString("audience"))
            assertEquals(next.force, payload.getBoolean("force"))
            val token = next.reply ?: throw BrokerAccessException.Unavailable()
            return JSONObject().put("access_token", token).put("expires_at", System.currentTimeMillis() + 600_000L)
        }
    }

    private companion object {
        const val ADDRESS = "reconnect@example.invalid"
        const val USER = "00000000-0000-4000-8000-000000000001"
        const val FIRST = "11111111-0000-4000-8000-000000000002"
        const val SECOND = "22222222-0000-4000-8000-000000000003"
        const val SIGNATURE = "00000000-0000-4000-8000-000000000004"
    }
}
