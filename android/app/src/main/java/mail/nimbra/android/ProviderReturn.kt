package mail.nimbra.android

import android.net.Uri
import android.os.Handler
import android.os.Looper
import java.util.UUID
import java.util.concurrent.Executor
import org.json.JSONObject
import uniffi.nimbra_ffi.SecretException
import uniffi.nimbra_ffi.SecretStore

/** Stores one short-lived provider return for the same signed-in project and user. */
internal class ProviderReturn(
    private val store: SecretStore, private val authService: String, private val worker: Executor,
) {
    private val handler = Handler(Looper.getMainLooper())
    private val service get() = "$authService-provider-return-v1"

    fun begin(resource: String, provider: String): JSONObject {
        require(resource in RESOURCES && provider in PROVIDERS)
        val user = checkNotNull(currentUser())
        val id = UUID.randomUUID().toString()
        write(JSONObject().put("id", id).put("user", user).put("createdAt", System.currentTimeMillis())
            .put("resource", resource).put("provider", provider))
        clearPortalProof()
        handler.postDelayed({ worker.execute { runCatching { expire(id) } } }, WINDOW_MS)
        return JSONObject().put("kind", BuildConfig.PROVIDER_RETURN_KIND)
    }

    /** Arm only the authorization URL that the visible workspace is about to open. */
    fun bindBrowserAttempt(url: Uri) {
        val pending = checkNotNull(activePending())
        val providerHost = if (pending.getString("provider") == "google") "accounts.google.com" else "login.microsoftonline.com"
        require(url.host == providerHost)
        val attempt = checkNotNull(url.getQueryParameters("state").singleOrNull())
        require(TOKEN.matches(attempt) && matchesProof(pending, attempt))
        require(!pending.has("attempt") || pending.getString("attempt") == attempt)
        write(pending.put("attempt", attempt))
    }

    fun accept(completion: Completion): Boolean {
        val pending = activePending() ?: return false
        if (pending.optString("resource") != completion.resource || pending.optString("provider") != completion.provider ||
            pending.optString("attempt") != completion.attempt || pending.has("completion") ||
            !matchesProof(pending, completion.attempt)
        ) return false
        val result = JSONObject().put("resource", completion.resource).put("provider", completion.provider)
            .put("attempt", completion.attempt)
        if (completion.receipt != null) result.put("receipt", completion.receipt) else result.put("cancelled", true)
        write(pending.put("completion", result))
        return true
    }

    fun take(): Any {
        val pending = activePending() ?: return JSONObject.NULL
        val result = pending.optJSONObject("completion") ?: return JSONObject.NULL
        if (!matchesProof(pending, result.optString("attempt"))) return JSONObject.NULL
        clear()
        return result
    }

    private fun matchesProof(pending: JSONObject, attempt: String): Boolean {
        val proof = activeProof() ?: return false
        return proof.getString("attempt") == attempt && proof.optString("resource") == pending.getString("resource") &&
            proof.optString("provider") == pending.getString("provider")
    }

    fun beforeSessionChange(nextUser: String?) {
        if (nextUser == null || nextUser != currentUser()) {
            clear()
            clearPortalProof()
        }
    }

    fun clear() {
        delete(service, ITEM)
    }

    fun storePortalProof(value: String) {
        val proof = JSONObject(value)
        val expiresAt = proof.getLong("expires")
        val remaining = expiresAt - System.currentTimeMillis()
        require(proof.getString("user") == currentUser() && remaining in 1..WINDOW_MS &&
            TOKEN.matches(proof.getString("attempt")))
        store.set(authService, PORTAL_PENDING, value.toByteArray())
        handler.postDelayed({ worker.execute {
            runCatching { readPortalProof() }
        } }, remaining)
    }

    fun readPortalProof(): Any = activeProof()?.toString() ?: JSONObject.NULL

    private fun activeProof(): JSONObject? {
        val proof = store.readJson(authService, PORTAL_PENDING) ?: return null
        val remaining = proof.getLong("expires") - System.currentTimeMillis()
        if (!TOKEN.matches(proof.optString("attempt")) || proof.getString("user") != currentUser() || remaining !in 1..WINDOW_MS) {
            clearPortalProof()
            return null
        }
        return proof
    }

    fun clearPortalProof() {
        delete(authService, PORTAL_PENDING)
    }

    private fun delete(service: String, key: String) {
        try {
            store.delete(service, key)
        } catch (_: SecretException.NotFound) {
            // There is no outstanding browser return.
        }
    }

    private fun activePending(): JSONObject? {
        val pending = read() ?: return null
        if (!fresh(pending) || pending.getString("user") != currentUser()) {
            clear()
            return null
        }
        return pending
    }

    private fun expire(id: String) {
        val pending = read() ?: return
        if (pending.getString("id") == id && !fresh(pending)) clear()
    }

    private fun read(): JSONObject? = store.readJson(service, ITEM)

    private fun write(pending: JSONObject) = store.set(service, ITEM, pending.toString().toByteArray())

    private fun fresh(pending: JSONObject) = System.currentTimeMillis() - pending.getLong("createdAt") in 0 until WINDOW_MS

    private fun currentUser(): String? = store.workspaceUser(authService)

    internal data class Completion(val resource: String, val provider: String, val attempt: String, val receipt: String?)

    companion object {
        private const val WINDOW_MS = 10 * 60 * 1000L
        private const val ITEM = "pending"
        const val PORTAL_PENDING = "nimbra-auth-provider-pending"
        private val RESOURCES = setOf("mail", "calendar")
        private val PROVIDERS = setOf("google", "microsoft")
        private val PAIR = Regex("([a-z]+)=([A-Za-z0-9_-]+)")
        private val TOKEN = Regex("[A-Za-z0-9_-]{43}")

        fun parse(uri: Uri): Completion? {
            if (uri.scheme != BuildConfig.PROVIDER_RETURN_SCHEME || uri.encodedAuthority != "oauth" ||
                uri.encodedPath != "/complete" || uri.encodedFragment != null
            ) return null
            val pairs = uri.encodedQuery?.split('&') ?: return null
            if (pairs.size != 4) return null
            val values = mutableMapOf<String, String>()
            for (pair in pairs) {
                val match = PAIR.matchEntire(pair) ?: return null
                if (values.put(match.groupValues[1], match.groupValues[2]) != null) return null
            }
            val resource = values["resource"] ?: return null
            val provider = values["provider"] ?: return null
            if (resource !in RESOURCES || provider !in PROVIDERS) return null
            val attempt = values["attempt"]?.takeIf(TOKEN::matches) ?: return null
            val receipt = values["receipt"]
            if (receipt == null && values["cancelled"] != "1") return null
            if (receipt != null && !TOKEN.matches(receipt)) return null
            return Completion(resource, provider, attempt, receipt)
        }
    }
}
