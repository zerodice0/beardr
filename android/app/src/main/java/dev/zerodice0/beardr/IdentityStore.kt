package dev.zerodice0.beardr

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import android.util.Base64
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Stores only the gateway pairing cookie; no SSH identity is needed. */
class IdentityStore(context: Context) {
    private val file = AtomicFile(File(context.noBackupFilesDir, "gateway-session.json"))
    private val alias = "beardr-gateway-session-v1"

    private fun encryptionKey(create: Boolean): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing = store.getKey(alias, null)
        if (existing is SecretKey) return existing
        check(create) { "Keystore key missing" }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setRandomizedEncryptionRequired(true)
                .build())
        }.generateKey()
    }

    @Synchronized fun save(origin: String, value: String) {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, encryptionKey(true))
        cipher.updateAAD(origin.toByteArray())
        val plaintext = value.toByteArray()
        val encrypted = try { cipher.doFinal(plaintext) } finally { plaintext.fill(0) }
        val saved = JSONObject().put("origin", origin)
            .put("iv", Base64.encodeToString(cipher.iv, Base64.NO_WRAP))
            .put("ciphertext", Base64.encodeToString(encrypted, Base64.NO_WRAP))
        val stream = file.startWrite()
        try {
            stream.write(saved.toString().toByteArray())
            file.finishWrite(stream)
        } catch (error: Exception) {
            file.failWrite(stream)
            throw error
        }
    }

    @Synchronized fun load(origin: String): String? {
        if (!file.baseFile.exists()) return null
        val saved = JSONObject(file.readFully().toString(Charsets.UTF_8))
        if (saved.getString("origin") != origin) return null
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, encryptionKey(false), GCMParameterSpec(128,
            Base64.decode(saved.getString("iv"), Base64.NO_WRAP)))
        cipher.updateAAD(origin.toByteArray())
        val plaintext = cipher.doFinal(Base64.decode(saved.getString("ciphertext"), Base64.NO_WRAP))
        return try { plaintext.toString(Charsets.UTF_8) } finally { plaintext.fill(0) }
    }
}
