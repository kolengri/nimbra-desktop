package mail.nimbra.android

import android.os.Bundle
import org.json.JSONObject
import uniffi.nimbra_ffi.ReplyRef
import uniffi.nimbra_ffi.SecretException
import uniffi.nimbra_ffi.SecretStore

/** Activity state holds opaque keys, including editors whose mailbox has yet to reconnect. */
internal class PendingComposerDrafts(state: Bundle?) {
    private val drafts = linkedMapOf<String, ComposerDraft?>()

    init {
        val keys = state?.getStringArrayList("composer-keys") ?: listOfNotNull(state?.getString("composer-key"))
        for (key in keys) drafts[key] = null
    }

    fun saveState(state: Bundle, openKey: String?) {
        val keys = linkedSetOf<String>()
        openKey?.let(keys::add)
        keys.addAll(drafts.keys)
        if (keys.isNotEmpty()) state.putStringArrayList("composer-keys", ArrayList(keys))
    }

    fun unloadedKeys() = drafts.filterValues { it == null }.keys.toList()

    fun loaded(key: String, draft: ComposerDraft?) {
        if (draft == null) drafts.remove(key) else drafts[key] = draft
    }

    fun availableKey(mailboxes: Set<String>) =
        drafts.entries.firstOrNull { it.value?.accountId in mailboxes }?.key

    fun take(key: String): ComposerDraft = checkNotNull(drafts.remove(key))
}

/** A local editor checkpoint. Provider draft APIs require a network connection. */
internal data class ComposerDraft(
    val accountId: String,
    val to: String,
    val subject: String,
    val body: String,
    val reply: ReplyRef?,
    val checkSent: Boolean = false,
) {
    fun save(store: SecretStore, key: String) {
        val record = JSONObject().put("account", accountId).put("to", to).put("subject", subject)
            .put("body", body).put("checkSent", checkSent)
        reply?.let { record.put("thread", it.threadId).put("message", it.messageId) }
        store.set(SERVICE, key, record.toString().toByteArray())
    }

    companion object {
        private const val SERVICE = "nimbra-composer-draft-v1"

        fun load(store: SecretStore, key: String): ComposerDraft? = store.readJson(SERVICE, key)?.let {
            ComposerDraft(it.getString("account"), it.getString("to"), it.getString("subject"),
                it.getString("body"), if (it.has("thread")) ReplyRef(it.getString("thread"), it.getString("message")) else null,
                it.optBoolean("checkSent"))
        }

        fun discard(store: SecretStore, key: String) {
            try {
                store.delete(SERVICE, key)
            } catch (_: SecretException.NotFound) {
                // A new composer may be closed before its first checkpoint.
            }
        }
    }
}
