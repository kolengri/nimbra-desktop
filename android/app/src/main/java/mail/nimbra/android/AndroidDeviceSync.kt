package mail.nimbra.android

import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import uniffi.device_sync.AppPassword
import uniffi.device_sync.DeviceLocal
import uniffi.device_sync.DeviceRequest
import uniffi.device_sync.DeviceState
import uniffi.device_sync.EnrollmentCredentials
import uniffi.device_sync.LocalAccount
import uniffi.device_sync.MailServer as SyncMailServer
import uniffi.device_sync.MailboxConfig
import uniffi.device_sync.MailboxDelta
import uniffi.device_sync.MailboxLink
import uniffi.device_sync.MailboxUpload
import uniffi.device_sync.PortableSetting
import uniffi.device_sync.SettingKey
import uniffi.device_sync.SettingDelta
import uniffi.device_sync.SignatureBaseline
import uniffi.device_sync.SignatureDelta
import uniffi.device_sync.SignatureEdit
import uniffi.device_sync.SignatureItem
import uniffi.device_sync.SignatureLink
import uniffi.device_sync.SignatureSet
import uniffi.device_sync.SyncClient
import uniffi.device_sync.SyncConfig
import uniffi.device_sync.SyncException
import uniffi.device_sync.SyncIssue
import uniffi.device_sync.SyncScope
import uniffi.device_sync.TransportSecurity
import uniffi.device_sync.acknowledgeDeviceSignatures
import uniffi.device_sync.projectMailboxRemovals
import uniffi.device_sync.decodeDeviceState
import uniffi.device_sync.encodeDeviceState
import uniffi.device_sync.newMailboxId
import uniffi.nimbra_ffi.Engine
import uniffi.nimbra_ffi.MailServer
import uniffi.nimbra_ffi.MailServers
import uniffi.nimbra_ffi.SecretException
import uniffi.nimbra_ffi.SecretStore
import uniffi.nimbra_ffi.ServerSecurity

/** Called on the app's single engine worker. Only counts and action guidance return to JS. */
internal fun synchronizeDevice(app: MailApplication, request: JSONObject): Any {
    val project = BuildConfig.NIMBRA_SUPABASE_URL
    val key = BuildConfig.NIMBRA_SUPABASE_PUBLISHABLE_KEY
    val userId = request.getString("userId")
    require(UUID.fromString(userId).toString() == userId)
    require(app.secretStore.workspaceUser(workspaceAuthService) == userId)
    val scope = SyncScope(project, userId)
    val stateKey = "$project\n$userId"
    val savedState = try {
        decodeDeviceState(app.secretStore.get(BASELINE_SERVICE, stateKey).toString(Charsets.UTF_8))
    } catch (_: SecretException.NotFound) {
        null
    }
    val removals = RemovedMailboxes(app.secretStore)
    val deletedIds = removals.ids()
    val pending = EnrollmentJournal(app.secretStore, scope)
    val state = pending.project(savedState, deletedIds)
    val action = request.getString("action")
    val resolving = action == "restorePreferences"
    require(action == "sync" || action == "enroll" || resolving)
    val enrollment = request.optJSONArray("enrollments") ?: JSONArray()
    require(action == "enroll" || enrollment.length() == 0)
    require(enrollment.length() <= 50)
    val engine = app.engine
    val accounts = engine.accounts().map { account ->
        val config = engine.androidSyncImapServers(account.id)?.let { servers ->
            MailboxConfig(account.email, servers.username, servers.imap.forSync(), servers.smtp.forSync())
        }
        LocalAccount(account.id, account.email, config, JSONObject(engine.androidSyncSignatures(account.id)).signatureSet())
    }
    val preferences = JSONObject(engine.androidSyncSettings())
    val keys = SettingKey.entries
    val local = DeviceLocal(keys.map { key ->
        val value = preferences.get(key.wireName())
        PortableSetting(key, if (value is String) JSONObject.quote(value) else value.toString())
    }, accounts)

    val passwords = Enrollment(enrollment) { id, typed ->
        val config = checkNotNull(accounts.singleOrNull { it.localId == id }?.passwordMailbox)
        engine.androidSyncVerifyEnrollment(id, config.email, config.forEngine(), typed)
    }
    passwords.use { credentials ->
        require(credentials.ids.all { id -> id !in deletedIds && accounts.any { it.localId == id && it.passwordMailbox != null } })
        val uploads = pending.prepare(credentials.ids, state.mailboxes)
        val enrolled = state.mailboxes.filter { link ->
            !link.suppressed && accounts.any { it.localId == link.localId && it.passwordMailbox != null }
        }.map { it.localId }
        val signatureIds = (enrolled + app.broker.liveLocalIds(userId) + credentials.ids).distinct()
        val device = DeviceRequest(userId, state, local, keys, !resolving, uploads, !resolving,
            if (resolving) emptyList() else signatureIds, deletedIds.toList())
        val origin = PortableSettingsOrigin(app.secretStore)
        val previous = origin.lastSettled()
        SyncClient(SyncConfig(project, key)).use { client ->
            val accessToken = request.getString("accessToken")
            request.remove("accessToken")
            val delta = if (resolving) client.resolveWorkspaceSettings(accessToken, device, previous)
                else client.reconcileDevice(accessToken, device, credentials.takeIf { it.ids.isNotEmpty() }, previous)
            try {
                require(delta.state.scope == scope)
                val changingOwner = previous != scope
                if (changingOwner) origin.begin(scope)
                var acknowledged = pending.project(delta.state, removals.ids())
                var mailboxCount = 0
                var preferenceCount = 0
                var signatureCount = 0
                var applicationFailures = 0
                fun save() = app.secretStore.set(BASELINE_SERVICE, stateKey, encodeDeviceState(acknowledged).toByteArray())
                // Reserve exact local IDs and restore guards before the first native write.
                save()
                for (mailbox in delta.mailboxes) {
                    acknowledged = try {
                        engine.installMailbox(mailbox, acknowledged, removals, pending)
                    } catch (_: Exception) {
                        applicationFailures++
                        continue
                    }
                    save()
                    if (acknowledged.mailboxes.any { it.syncId == mailbox.profile.syncId && !it.suppressed }) mailboxCount++
                }
                pending.acknowledge(acknowledged.mailboxes)
                for (setting in delta.settings) {
                    if (acknowledged.applySetting(setting, engine::androidSyncApplySettings)) preferenceCount++
                    save()
                }
                for (signature in delta.signatures) {
                    val applied = try {
                        engine.installSignatures(signature)
                    } catch (_: Exception) {
                        null
                    }
                    if (applied == null) {
                        applicationFailures++
                        continue
                    }
                    acknowledged = acknowledgeDeviceSignatures(acknowledged, applied)
                    save()
                    signatureCount++
                }
                if (changingOwner && keys.all { key ->
                    acknowledged.settings.any { it.setting.key == key } || acknowledged.settingGuards.any { it.expected.key == key && it.blocked }
                }) {
                    origin.settle(scope)
                }
                val message = summary(mailboxCount, preferenceCount, signatureCount, applicationFailures, delta.issues)
                val conflicts = acknowledged.settingGuards.filter { it.blocked }.map { it.expected.key.wireName() }.distinct()
                return if (conflicts.isEmpty()) message else JSONObject().put("summary", message)
                    .put("preferenceConflicts", JSONArray(conflicts))
            } finally {
                delta.destroy()
            }
        }
    }
}

internal fun DeviceState.applySetting(delta: SettingDelta, apply: (String, String) -> Boolean): Boolean {
    val key = delta.next.setting.key
    require(delta.expected.key == key)
    if (!apply(delta.expected.toPatch(), delta.next.setting.toPatch())) {
        settingGuards.single { it.expected.key == key }.blocked = true
        return false
    }
    settings = settings.filterNot { it.setting.key == key } + delta.next
    settingGuards = settingGuards.filterNot { it.expected.key == key }
    return true
}

/** Global to the mail installation, including across workspace sign-out and project changes. */
internal class PortableSettingsOrigin(private val store: SecretStore) {
    private val service = "nimbra-device-settings-origin-v1"
    private val item = "installation"

    fun lastSettled(): SyncScope? {
        val record = store.readJson(service, item) ?: return null
        return when (record.getString("phase")) {
            "applying" -> null // A crash can leave fields supplied by either profile.
            "settled" -> SyncScope(record.getString("project"), record.getString("user"))
            else -> error("Invalid portable settings origin.")
        }
    }

    fun begin(scope: SyncScope) = save(scope, "applying")
    fun settle(scope: SyncScope) = save(scope, "settled")

    private fun save(scope: SyncScope, phase: String) {
        val record = JSONObject().put("project", scope.project).put("user", scope.userId).put("phase", phase)
        store.set(service, item, record.toString().toByteArray())
    }
}

/** Written on the engine worker, including when signed out or offline. */
internal class RemovedMailboxes(private val store: SecretStore) {
    private val service = "nimbra-removed-imap-ids-v1"
    private val item = "installation"

    fun ids(): Set<String> = store.readJson(service, item)?.keys()?.asSequence()?.toSet().orEmpty()

    fun remove(engine: Engine, id: String) {
        val removed = store.readJson(service, item) ?: JSONObject()
        if (!removed.has(id)) {
            removed.put(id, true)
            store.set(service, item, removed.toString().toByteArray())
        }
        engine.removeAccount(id)
        engine.androidSyncFlushSettings()
    }
}

internal fun Engine.installMailbox(
    delta: MailboxDelta, beforeApply: DeviceState, removals: RemovedMailboxes, pending: EnrollmentJournal,
): DeviceState {
    // Recheck local intent even if the server issued this grant before mailbox removal.
    val state = pending.project(beforeApply, removals.ids())
    val cloudId = delta.profile.syncId
    if (state.mailboxes.any { it.syncId == cloudId && it.suppressed }) return state
    val config = checkNotNull(delta.profile.config)
    val servers = config.forEngine()
    val reservation = delta.reservation
    val id = if (reservation != null) {
        require(delta.localId == null && reservation.syncId == cloudId && reservation.revision == delta.profile.revision &&
            reservation.config == config && state.mailboxReservations.single { it.syncId == cloudId } == reservation)
        reservation.localId
    } else {
        checkNotNull(delta.localId).also { id ->
            require(state.mailboxes.any { it.syncId == cloudId && it.localId == id && !it.suppressed })
        }
    }

    val matches = accounts().filter { it.id == id || it.email.equals(config.email, ignoreCase = true) }
    if (matches.isEmpty() && reservation != null) {
        androidSyncInstallReservedImap(id, config.email, servers, delta.appPassword.forMailEngine())
    } else {
        val account = matches.single()
        check(account.id == id && account.email.equals(config.email, ignoreCase = true) && androidSyncImapServers(id) == servers)
        updateImapPassword(id, delta.appPassword.forMailEngine())
        androidSyncFlushSettings()
    }
    state.mailboxes = state.mailboxes.filterNot { it.syncId == cloudId } + MailboxLink(cloudId, id, delta.profile.revision, false)
    state.mailboxReservations = state.mailboxReservations.filterNot { it.syncId == cloudId }
    return state
}

private fun Engine.installSignatures(delta: SignatureDelta): SignatureBaseline? {
    val encoded = JSONObject()
        .put("address", delta.remote.address)
        .put("expected_account_id", delta.expectedAccountId ?: JSONObject.NULL)
        .put("expected_local", delta.expectedLocal.toJson())
        .put("edits", JSONArray(delta.edits.map { it.toJson() }))
        .put("links", JSONArray(delta.links.map { it.toJson() }))
        .put("set_default", delta.setDefault)
        .put("default_cloud_id", delta.remote.bundle.defaultId ?: JSONObject.NULL)
    val committed = androidSyncApplySignatures(encoded.toString())?.let(::JSONObject) ?: return null
    val links = committed.getJSONArray("links")
    return SignatureBaseline(
        delta.remote,
        committed.getString("account_id"),
        committed.getJSONObject("local").signatureSet(),
        List(links.length()) { i ->
            val link = links.getJSONObject(i)
            SignatureLink(link.getString("cloud_id"), link.getString("local_id"), link.getBoolean("managed"))
        },
    )
}

internal class Enrollment(entries: JSONArray, private val verify: (String, String) -> String) : EnrollmentCredentials, AutoCloseable {
    private val values = mutableMapOf<String, String>()
    private val handedOut = mutableListOf<AppPassword>()
    val ids get() = values.keys.toList()

    init {
        for (i in 0 until entries.length()) {
            val entry = entries.getJSONObject(i)
            val id = entry.getString("id")
            val password = entry.getString("password")
            entry.remove("password")
            require(id !in values && password.length in 1..1024)
            values[id] = password
        }
    }

    // The Rust planner calls this only after checking owner, configuration and revision.
    override fun appPassword(localId: String): AppPassword? = values.remove(localId)?.let { typed ->
        val checked = try {
            verify(localId, typed)
        } catch (_: Exception) {
            throw SyncException.CredentialRejected()
        }
        AppPassword(checked).also(handedOut::add)
    }

    override fun close() {
        values.clear()
        handedOut.forEach { it.destroy() }
        handedOut.clear()
    }
}

/** A proposed ID survives a lost server response until the matching link has been saved. */
internal class EnrollmentJournal(private val store: SecretStore, private val scope: SyncScope) {
    private val scopeKey = "${scope.project}\n${scope.userId}"
    private val service = "nimbra-device-enrollment-v1"
    private val pending = store.readJson(service, scopeKey) ?: JSONObject()

    fun project(state: DeviceState?, removed: Set<String>): DeviceState {
        val entries = pending.keys().asSequence().associateWith(pending::getString)
        return projectMailboxRemovals(scope, state, removed.toList(), entries)
    }

    fun prepare(ids: List<String>, links: List<MailboxLink>): List<MailboxUpload> {
        var changed = false
        val uploads = ids.map { id ->
            val link = links.singleOrNull { it.localId == id && !it.suppressed }
            val syncId = link?.syncId ?: if (pending.has(id)) pending.getString(id) else newMailboxId().also {
                pending.put(id, it)
                changed = true
            }
            MailboxUpload(id, syncId, link?.revision ?: 0L)
        }
        if (changed) save()
        return uploads
    }

    fun acknowledge(links: List<MailboxLink>) {
        var changed = false
        for (link in links) {
            if (pending.optString(link.localId) == link.syncId) {
                pending.remove(link.localId)
                changed = true
            }
        }
        if (changed) save()
    }

    private fun save() = store.set(service, scopeKey, pending.toString().toByteArray())
}

private fun MailServer.forSync() = SyncMailServer(
    host, port,
    if (security == ServerSecurity.TLS) TransportSecurity.TLS else TransportSecurity.START_TLS,
)

private fun SyncMailServer.forEngine() = MailServer(
    host, port,
    if (security == TransportSecurity.TLS) ServerSecurity.TLS else ServerSecurity.START_TLS,
)

private fun MailboxConfig.forEngine() = MailServers(username, imap.forEngine(), smtp.forEngine())

private fun SettingKey.wireName() = name.lowercase(java.util.Locale.ROOT)
private fun PortableSetting.toPatch() = JSONObject().put(key.wireName(), JSONTokener(valueJson).nextValue()).toString()

private fun JSONObject.signatureSet(): SignatureSet {
    val items = getJSONArray("items")
    return SignatureSet(List(items.length()) { i ->
        val item = items.getJSONObject(i)
        SignatureItem(item.getString("id"), item.getString("name"), item.getString("html"))
    }, if (isNull("default_id")) null else getString("default_id"))
}

private fun SignatureItem.toJson() = JSONObject().put("id", id).put("name", name).put("html", html)

private fun SignatureSet.toJson() = JSONObject()
    .put("items", JSONArray(items.map { it.toJson() }))
    .put("default_id", defaultId ?: JSONObject.NULL)

private fun SignatureLink.toJson() = JSONObject().put("cloud_id", cloudId).put("local_id", localId).put("managed", managed)

private fun SignatureEdit.toJson(): JSONObject = when (this) {
    is SignatureEdit.Add -> item.toJson().put("type", "add").put("cloud_id", item.id).put("local_id", localId)
    is SignatureEdit.Update -> item.toJson().put("type", "update").put("local_id", localId)
    is SignatureEdit.Remove -> JSONObject().put("type", "remove").put("local_id", localId)
}

private fun summary(mailboxes: Int, preferences: Int, signatures: Int, failed: Int, issues: List<SyncIssue>): String {
    val messages = mutableListOf("Applied $mailboxes mailbox, $preferences preference and $signatures signature changes.")
    if (failed > 0) messages.add("$failed changes could not be applied. Refresh to try again.")
    if (issues.any { it is SyncIssue.UnsupportedCredential }) {
        messages.add("Link Google and Microsoft OAuth mailboxes from Account and calendars.")
    }
    if (issues.any { it is SyncIssue.MailboxUnavailable || it is SyncIssue.CredentialRequired }) {
        messages.add("Some mailboxes need an app password or are unavailable.")
    }
    if (issues.any { it is SyncIssue.SettingConflict || it is SyncIssue.MailboxConflict || it is SyncIssue.SignatureConflict }) {
        messages.add("Some changes conflict with this device’s current data.")
    }
    return messages.joinToString(" ")
}

private const val BASELINE_SERVICE = "nimbra-device-baseline-v1"
