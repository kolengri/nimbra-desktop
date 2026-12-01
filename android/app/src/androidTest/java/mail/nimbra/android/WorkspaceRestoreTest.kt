package mail.nimbra.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.device_sync.AppPassword
import uniffi.device_sync.DeviceState
import uniffi.device_sync.MailServer as SyncServer
import uniffi.device_sync.MailboxConfig
import uniffi.device_sync.MailboxDelta
import uniffi.device_sync.MailboxProfile
import uniffi.device_sync.MailboxReservation
import uniffi.device_sync.PortableSetting
import uniffi.device_sync.SettingDelta
import uniffi.device_sync.SettingGuard
import uniffi.device_sync.SettingKey
import uniffi.device_sync.SyncScope
import uniffi.device_sync.TransportSecurity
import uniffi.device_sync.VersionedSetting
import uniffi.device_sync.decodeDeviceState
import uniffi.device_sync.encodeDeviceState
import uniffi.device_sync.suppressDeviceMailboxes
import uniffi.nimbra_ffi.Account
import uniffi.nimbra_ffi.AccountKind
import uniffi.nimbra_ffi.Engine
import uniffi.nimbra_ffi.MailServers
import uniffi.nimbra_ffi.NoHandle
import uniffi.nimbra_ffi.SecretStore

@RunWith(AndroidJUnit4::class)
class WorkspaceRestoreTest {
    private val store = MemoryStore()
    private val removals = RemovedMailboxes(store)
    private val scope = SyncScope("https://unit.invalid", "00000000-0000-4000-8000-000000000001")
    private val journal get() = EnrollmentJournal(store, scope)
    private val server = SyncServer("imap.example.invalid", 993u, TransportSecurity.TLS)
    private val config = MailboxConfig("fixture@example.invalid", "fixture", server, server.copy(port = 465u))
    private val reservation = MailboxReservation("00000000-0000-4000-8000-000000000002", "012345abcdef", config, 1)
    private fun state() = DeviceState(scope, emptyList(), emptyList(), emptyList(), emptyList(), listOf(reservation), emptyList())

    @Test fun lostLinkAcknowledgementReusesOnlyTheGrantedAccount() {
        val engine = MailboxFixture()
        val savedBeforeApply = encodeDeviceState(state())
        val profile = MailboxProfile(reservation.syncId, 1, config)
        AppPassword("fixture-password").use { secret ->
            val offered = MailboxDelta(profile, null, reservation, secret)
            engine.installMailbox(offered, decodeDeviceState(savedBeforeApply), removals, journal)
            val recovered = engine.installMailbox(offered, decodeDeviceState(savedBeforeApply), removals, journal)
            assertEquals(1, engine.adds)
            assertEquals(1, engine.rotations)
            assertTrue(recovered.mailboxReservations.isEmpty())
            assertEquals(reservation.localId, recovered.mailboxes.single().localId)

            fun reject(delta: MailboxDelta, state: DeviceState) {
                assertTrue(runCatching { engine.installMailbox(delta, state, removals, journal) }.isFailure)
                assertTrue(state.mailboxes.isEmpty())
                assertEquals(1, engine.adds)
                assertEquals(1, engine.rotations)
            }
            reject(offered, state().copy(mailboxReservations = emptyList()))
            reject(offered.copy(profile = profile.copy(revision = 2)), state())
            reject(offered.copy(profile = profile.copy(config = null)), state())
            reject(offered.copy(profile = profile.copy(config = config.copy(username = "other"))), state())
            engine.account = engine.account!!.copy(id = "ba9876543210")
            reject(offered, state())
            engine.account = engine.account!!.copy(id = reservation.localId, email = "other@example.invalid")
            reject(offered, state())
        }
    }

    @Test fun explicitRemovalSupersedesAnInFlightRestoreAndRotation() {
        val engine = MailboxFixture()
        val beforeInstall = encodeDeviceState(state())
        val profile = MailboxProfile(reservation.syncId, 1, config)
        AppPassword("fixture-password").use { secret ->
            val offered = MailboxDelta(profile, null, reservation, secret)
            val linked = engine.installMailbox(offered, decodeDeviceState(beforeInstall), removals, journal)
            assertFalse(linked.mailboxes.single().suppressed)
            removals.remove(engine, reservation.localId)
            val reopened = RemovedMailboxes(store)
            val pending = engine.installMailbox(offered, decodeDeviceState(beforeInstall), reopened, journal)
            assertNull(engine.account)
            assertTrue(pending.mailboxes.single().suppressed)
            assertTrue(pending.mailboxReservations.isEmpty())

            val manualId = "ba9876543210"
            engine.account = Account(manualId, config.email, AccountKind.IMAP, true)
            val rotation = MailboxDelta(profile.copy(revision = 2), reservation.localId, null, secret)
            assertTrue(engine.installMailbox(rotation, linked, reopened, journal).mailboxes.single().suppressed)
            assertEquals(manualId, engine.account?.id)
            assertEquals(1, engine.adds)
            assertEquals(0, engine.rotations)
            val stale = suppressDeviceMailboxes(decodeDeviceState(beforeInstall), reopened.ids().toList())
            assertEquals(pending, stale)
            assertFalse(manualId in reopened.ids())
        }
    }

    @Test fun removedOriginalEnrollmentSupersedesAFreshRestoreIdWithoutAnAcknowledgedBaseline() {
        val originalId = "aa0000000001"
        val manualId = "bb0000000002"
        val engine = MailboxFixture()
        // The older journal is scoped by project and user and maps local IDs to cloud UUIDs.
        store.set("nimbra-device-enrollment-v1", "${scope.project}\n${scope.userId}",
            org.json.JSONObject().put(originalId, reservation.syncId).toString().toByteArray())
        engine.account = Account(originalId, config.email, AccountKind.IMAP, true)
        removals.remove(engine, originalId)
        val recovered = journal.project(null, removals.ids())
        val link = recovered.mailboxes.single()
        assertTrue(link.suppressed)
        assertEquals(originalId, link.localId)
        assertEquals(reservation.syncId, link.syncId)
        assertTrue(EnrollmentJournal(store, scope.copy(userId = "other")).project(null, removals.ids()).mailboxes.isEmpty())

        engine.account = Account(manualId, config.email, AccountKind.IMAP, true)
        AppPassword("fixture-password").use { secret ->
            val offered = MailboxDelta(MailboxProfile(reservation.syncId, 1, config), null, reservation, secret)
            val skipped = engine.installMailbox(offered, state(), removals, journal)
            assertEquals(originalId, skipped.mailboxes.single().localId)
            assertTrue(skipped.mailboxes.single().suppressed)
            assertTrue(skipped.mailboxReservations.isEmpty())
            assertEquals(0, engine.adds)
            assertEquals(0, engine.rotations)
            assertEquals(manualId, engine.account?.id)
        }
        journal.acknowledge(recovered.mailboxes)
        assertEquals(recovered, journal.project(decodeDeviceState(encodeDeviceState(recovered)), removals.ids()))
        assertNotEquals(reservation.syncId, journal.prepare(listOf(manualId), recovered.mailboxes).single().syncId)
    }

    @Test fun failedRemovalRecordLeavesTheNativeMailboxAlone() {
        val engine = MailboxFixture()
        val account = Account(reservation.localId, config.email, AccountKind.IMAP, true)
        engine.account = account
        val failing = object : SecretStore by store {
            override fun set(service: String, account: String, secret: ByteArray) = error("Storage unavailable")
        }
        assertTrue(runCatching { RemovedMailboxes(failing).remove(engine, account.id) }.isFailure)
        assertEquals(account, engine.account)
        assertTrue(removals.ids().isEmpty())
    }

    @Test fun stalePreferenceGuardSurvivesRestartUntilAnExplicitRestoreSucceeds() {
        val expected = PortableSetting(SettingKey.THEME, "\"system\"")
        val next = VersionedSetting(PortableSetting(SettingKey.THEME, "\"dark\""), 4)
        val state = state().copy(settingGuards = listOf(SettingGuard(expected, next, false)))
        assertFalse(state.applySetting(SettingDelta(expected, next)) { _, _ -> false })
        val recovered = decodeDeviceState(encodeDeviceState(state))
        assertTrue(recovered.settingGuards.single().blocked)
        assertTrue(recovered.settings.isEmpty())
        val observed = PortableSetting(SettingKey.THEME, "\"light\"")
        assertTrue(recovered.applySetting(SettingDelta(observed, next)) { before, after ->
            before == """{"theme":"light"}""" && after == """{"theme":"dark"}"""
        })
        assertEquals(next, recovered.settings.single())
        assertTrue(recovered.settingGuards.isEmpty())
    }

    private class MailboxFixture : Engine(NoHandle) {
        var account: Account? = null
        var adds = 0
        var rotations = 0
        private var servers: MailServers? = null

        override fun accounts() = listOfNotNull(account)
        override fun androidSyncImapServers(accountId: String) = servers.takeIf { account?.id == accountId }
        override fun androidSyncInstallReservedImap(accountId: String, email: String, servers: MailServers, password: String) {
            check(account == null)
            this.servers = servers
            account = Account(accountId, email, AccountKind.IMAP, true)
            adds++
        }
        override fun updateImapPassword(accountId: String, password: String): Account {
            rotations++
            return checkNotNull(account?.takeIf { it.id == accountId })
        }
        override fun removeAccount(accountId: String) {
            check(account?.id == accountId)
            account = null
        }
        override fun androidSyncFlushSettings() = Unit
    }
}
