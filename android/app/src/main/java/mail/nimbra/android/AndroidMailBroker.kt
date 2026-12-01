package mail.nimbra.android

import java.io.ByteArrayOutputStream
import java.net.URI
import java.util.UUID
import javax.net.ssl.HttpsURLConnection
import org.json.JSONObject
import uniffi.nimbra_ffi.BrokerAccessException
import uniffi.nimbra_ffi.BrokerMailbox
import uniffi.nimbra_ffi.MailboxAccess

/** Nimbra Auth remains in the portal. This broker keeps only short-lived access in memory. */
internal class AndroidMailBroker(
    private val app: MailApplication,
    private val call: (String, JSONObject, Int) -> JSONObject = ::callMailApi,
) : MailboxAccess {
    private var session: Session? = null
    private val cache = mutableMapOf<Pair<String, String>, ProviderAccess>()

    fun liveLocalIds(userId: String): List<String> {
        if (synchronized(this) { session?.userId != userId }) return emptyList()
        return app.engine.androidSyncBrokerAccountIds()
    }

    /** Called with the current portal session from the serialized engine worker. */
    fun applySession(request: JSONObject) {
        require(request.has("userId") && request.has("accessToken"))
        if (request.isNull("userId") && request.isNull("accessToken")) {
            disconnect()
            return
        }
        val userId = request.getString("userId")
        val bearer = request.getString("accessToken")
        request.remove("accessToken")
        require(UUID.fromString(userId).toString() == userId && bearer.isGraphic(8192))
        val previous = synchronized(this) { session }
        if (previous != null && previous.userId != userId) disconnect()

        val reply = try {
            call(bearer, JSONObject().put("action", "mailboxes.list"), 6000)
        } catch (expired: BrokerAccessException.SignedOut) {
            disconnect()
            throw expired
        }
        require(reply.getString("user_id") == userId)
        val entries = reply.getJSONArray("mailboxes")
        val mailboxes = List(entries.length()) { index ->
            val entry = entries.getJSONObject(index)
            val id = entry.getString("id")
            val provider = entry.getString("provider")
            require(UUID.fromString(id).toString() == id && provider in PROVIDERS)
            BrokerMailbox(id, provider, entry.getString("email"))
        }.sortedBy { it.id }
        val next = Session(userId, bearer, mailboxes)
        synchronized(this) {
            if (session?.bearer != bearer) cache.values.forEach { it.expiresAt = 0 }
            cache.keys.retainAll { it.first in next.allowed }
            session = next
        }
        try {
            if (previous == null || previous.userId != userId || previous.mailboxes != mailboxes) {
                app.engine.setBrokerMailboxes(mailboxes, this)
            }
        } catch (_: Exception) {
            disconnect()
            throw BrokerAccessException.Unavailable()
        }
    }

    @Synchronized
    override fun rejectToken(id: String, refused: String) {
        for ((key, access) in cache) {
            if (key.first == id && access.token == refused) access.rejected = true
        }
    }

    @Synchronized
    override fun token(id: String, audience: String, timeoutMs: ULong): String {
        val active = session ?: throw BrokerAccessException.SignedOut()
        if (id !in active.allowed || audience !in AUDIENCES) throw BrokerAccessException.SignedOut()
        val key = id to audience
        val now = System.currentTimeMillis()
        val cached = cache[key]
        val force = cached?.rejected == true
        if (!force) cached?.takeIf { it.expiresAt > now + 60_000L }?.let { return it.token }
        val halfDeadline = (timeoutMs.coerceAtMost(12_000uL).toInt() / 2).coerceAtLeast(1)
        val payload = JSONObject().put("action", "mailboxes.access")
            .put("id", id).put("audience", audience).put("force", force)
        val response = call(active.bearer, payload, halfDeadline)
        try {
            val access = ProviderAccess(response.getString("access_token"), response.getLong("expires_at"))
            require(access.token.isGraphic(16_384) && access.expiresAt > System.currentTimeMillis())
            if (force && access.token == cached?.token) throw BrokerAccessException.Unavailable()
            cache[key] = access
            return access.token
        } catch (_: Exception) {
            throw BrokerAccessException.Unavailable()
        }
    }

    fun disconnect() {
        val installed = synchronized(this) {
            val hadSession = session != null
            session = null
            cache.clear()
            hadSession
        }
        if (installed) app.engine.setBrokerMailboxes(emptyList(), null)
    }

    private fun String.isGraphic(limit: Int) = length in 1..limit && all { it in '!'..'~' }

    private class Session(val userId: String, val bearer: String, val mailboxes: List<BrokerMailbox>) {
        val allowed = mailboxes.map { it.id }.toSet()
    }

    private class ProviderAccess(val token: String, var expiresAt: Long, var rejected: Boolean = false)

    companion object {
        private val PROVIDERS = setOf("google", "microsoft")
        private val AUDIENCES = setOf("mail", "profile")
    }
}

private const val RESPONSE_LIMIT = 256 * 1024

private fun callMailApi(bearer: String, payload: JSONObject, deadlineMs: Int): JSONObject {
    val origin = URI(BuildConfig.NIMBRA_SUPABASE_URL)
    require(origin.scheme == "https" && origin.host != null && origin.userInfo == null &&
        origin.query == null && origin.fragment == null && origin.path in setOf("", "/")
    )
    val connection = origin.resolve("/functions/v1/mail-api").toURL().openConnection() as HttpsURLConnection
    try {
        val bytes = payload.toString().toByteArray(Charsets.UTF_8)
        connection.instanceFollowRedirects = false
        connection.connectTimeout = deadlineMs
        connection.readTimeout = deadlineMs
        connection.useCaches = false
        connection.requestMethod = "POST"
        connection.doOutput = true
        connection.setFixedLengthStreamingMode(bytes.size)
        connection.setRequestProperty("Content-Type", "application/json")
        connection.setRequestProperty("Accept", "application/json")
        connection.setRequestProperty("apikey", BuildConfig.NIMBRA_SUPABASE_PUBLISHABLE_KEY)
        connection.setRequestProperty("Authorization", "Bearer $bearer")
        connection.outputStream.use { it.write(bytes) }
        when (connection.responseCode) {
            401, 403, 404, 409 -> throw BrokerAccessException.SignedOut()
            in 200..299 -> Unit
            else -> throw BrokerAccessException.Unavailable()
        }
        return connection.inputStream.use { input ->
            val output = ByteArrayOutputStream()
            val buffer = ByteArray(8192)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                require(output.size() + count <= RESPONSE_LIMIT)
                output.write(buffer, 0, count)
            }
            JSONObject(output.toString("UTF-8"))
        }
    } catch (error: BrokerAccessException) {
        throw error
    } catch (_: Exception) {
        throw BrokerAccessException.Unavailable()
    } finally {
        connection.disconnect()
    }
}
