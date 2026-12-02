package mail.nimbra.android

import android.os.Bundle
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.UUID
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.nimbra_ffi.ReplyRef

@RunWith(AndroidJUnit4::class)
class ComposerDraftTest {
    @Test fun awaitingMailboxSurvivesAnotherEditorAndASecondRecreation() {
        val original = ComposerDraft("old-id", "draft@example.invalid", "First", "Keep this", null)
        val other = original.copy(accountId = "other-id", subject = "Second")
        val legacyState = Bundle().apply { putString("composer-key", "first-key") }
        val waiting = PendingComposerDrafts(legacyState)
        waiting.loaded("first-key", original)
        assertNull(waiting.availableKey(setOf("other-id")))
        val bundle = Bundle()
        waiting.saveState(bundle, "other-key")
        assertEquals(listOf("other-key", "first-key"), bundle.getStringArrayList("composer-keys"))

        val reopened = PendingComposerDrafts(bundle)
        assertEquals(listOf("other-key", "first-key"), reopened.unloadedKeys())
        reopened.loaded("first-key", original)
        reopened.loaded("other-key", other)
        val both = setOf("old-id", "other-id")
        assertEquals(other, reopened.take(checkNotNull(reopened.availableKey(both))))
        assertNull(reopened.availableKey(setOf("new-id-for-the-same-address")))
        assertEquals(original, reopened.take(checkNotNull(reopened.availableKey(both))))
        assertNull(reopened.availableKey(both))
    }

    @Test fun interruptedReplyReopensFromCiphertextAndDiscardOnlyClearsItsOwnEditor() {
        val key = UUID.randomUUID().toString()
        val otherKey = UUID.randomUUID().toString()
        val directory = File(InstrumentationRegistry.getInstrumentation().targetContext.cacheDir, key)
        val store = AndroidSecretStore(directory)
        val reply = ComposerDraft("native-mailbox", "a@example.invalid, unfinished@", "Re: café",
            "First line\nSecond line", ReplyRef("thread", "message"))
        val other = reply.copy(accountId = "other-mailbox", body = "Other editor")
        try {
            reply.save(store, key)
            other.save(store, otherKey)
            val reopened = AndroidSecretStore(directory)
            assertEquals(reply, ComposerDraft.load(reopened, key))
            assertTrue(directory.listFiles()!!.none { it.readBytes().toString(Charsets.UTF_8).contains(reply.body) })
            val uncertain = reply.copy(checkSent = true)
            uncertain.save(reopened, key)
            assertEquals(uncertain, ComposerDraft.load(store, key))
            ComposerDraft.discard(reopened, key)
            assertNull(ComposerDraft.load(store, key))
            assertEquals(other, ComposerDraft.load(store, otherKey))
        } finally {
            ComposerDraft.discard(store, key)
            ComposerDraft.discard(store, otherKey)
            directory.delete()
        }
    }
}
