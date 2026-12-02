package mail.nimbra.android

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONObject
import uniffi.nimbra_ffi.SecretException
import uniffi.nimbra_ffi.SecretStore

/** Each engine item has a separate, non-exportable Android Keystore key. */
internal class AndroidSecretStore(private val directory: File) : SecretStore {
    private val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    @Synchronized
    override fun get(service: String, account: String): ByteArray = checked {
        val item = item(service, account)
        val bytes = try {
            item.file.readFully()
        } catch (error: FileNotFoundException) {
            if (item.file.baseFile.exists()) throw error
            throw SecretException.NotFound()
        }
        require(bytes.size >= 1 + NONCE_BYTES + TAG_BITS / 8 && bytes[0] == VERSION)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        val nonce = GCMParameterSpec(TAG_BITS, bytes, 1, NONCE_BYTES)
        val key = checkNotNull(keyStore.getKey(item.alias, null) as? SecretKey)
        cipher.init(Cipher.DECRYPT_MODE, key, nonce)
        cipher.updateAAD(item.identity)
        cipher.doFinal(bytes, 1 + NONCE_BYTES, bytes.size - 1 - NONCE_BYTES)
    }

    @Synchronized
    override fun set(service: String, account: String, secret: ByteArray) = checked {
        try {
            val item = item(service, account)
            val key = keyStore.getKey(item.alias, null) as? SecretKey ?: run {
                check(!item.file.baseFile.exists())
                createKey(item.alias)
            }
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, key)
            cipher.updateAAD(item.identity)
            val nonce = cipher.iv
            check(nonce.size == NONCE_BYTES)
            val encoded = byteArrayOf(VERSION) + nonce + cipher.doFinal(secret)
            val output = item.file.startWrite()
            try {
                output.write(encoded)
                item.file.finishWrite(output)
            } catch (error: Exception) {
                item.file.failWrite(output)
                throw error
            }
            // AtomicFile.finishWrite reports rename failures only to the system log.
            check(MessageDigest.isEqual(encoded, item.file.readFully()))
        } finally {
            secret.fill(0)
        }
    }

    @Synchronized
    override fun delete(service: String, account: String) = checked {
        val item = item(service, account)
        if (!keyStore.containsAlias(item.alias) && !item.file.baseFile.exists()) {
            throw SecretException.NotFound()
        }
        // Removing the key makes any surviving ciphertext unreadable.
        keyStore.deleteEntry(item.alias)
        item.file.delete()
        check(!item.file.baseFile.exists())
    }

    private fun createKey(alias: String): SecretKey {
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build(),
        )
        return generator.generateKey()
    }

    private fun item(service: String, account: String): Item {
        val identity = "$service\u0000$account".toByteArray(Charsets.UTF_8)
        val hash = MessageDigest.getInstance("SHA-256").digest(identity)
            .joinToString("") { "%02x".format(it) }
        return Item("nimbra-secret-v1-$hash", AtomicFile(File(directory, hash)), identity)
    }

    private fun <T> checked(action: () -> T): T = try {
        action()
    } catch (error: SecretException) {
        throw error
    } catch (_: Exception) {
        throw SecretException.Unavailable("Android could not access Nimbra’s secure storage.")
    }

    private data class Item(val alias: String, val file: AtomicFile, val identity: ByteArray)

    private companion object {
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val VERSION: Byte = 1
        const val NONCE_BYTES = 12
        const val TAG_BITS = 128
    }
}

internal fun SecretStore.workspaceUser(authService: String): String? =
    readJson(authService, WORKSPACE_SESSION)?.optJSONObject("user")?.optString("id")

internal fun SecretStore.readJson(service: String, key: String): JSONObject? = try {
    get(service, key).let { bytes ->
        try {
            JSONObject(bytes.toString(Charsets.UTF_8))
        } finally {
            bytes.fill(0)
        }
    }
} catch (_: SecretException.NotFound) {
    null
}
