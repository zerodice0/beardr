package io.github.zerodice0.beardr.storage

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import io.github.zerodice0.beardr.connection.HostIdentity
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import java.util.Base64
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

interface CredentialStore {
    fun save(host: HostIdentity, value: String)
    fun load(host: HostIdentity): String?
}

class IdentityStore(context: Context) : CredentialStore {
    private val noBackup = context.noBackupFilesDir
    private val directory = File(noBackup, "hosts")
    private val lastPane = context.getSharedPreferences("last-pane", Context.MODE_PRIVATE)
    private val alias = "beardr-host-credentials-v2"

    private fun encryptionKey(create: Boolean): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        check(create)
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setRandomizedEncryptionRequired(true)
                .build())
        }.generateKey()
    }

    private fun file(host: HostIdentity) = AtomicFile(File(directory, "${CredentialCipher.id(host)}.json"))
    private fun read(file: AtomicFile) = JSONObject(file.readFully().toString(Charsets.UTF_8))

    @Synchronized override fun save(host: HostIdentity, value: String) {
        val plaintext = value.toByteArray()
        val (iv, encrypted) = try { CredentialCipher.seal(encryptionKey(true), host, plaintext) }
            finally { plaintext.fill(0) }
        val base64 = Base64.getEncoder()
        val saved = JSONObject().put("origin", host.origin).put("fingerprint", host.fingerprint)
            .put("iv", base64.encodeToString(iv)).put("ciphertext", base64.encodeToString(encrypted))
        val target = file(host)
        val stream = target.startWrite()
        try {
            stream.write(saved.toString().toByteArray())
            target.finishWrite(stream)
        } catch (error: Exception) {
            target.failWrite(stream)
            throw error
        }
    }

    @Synchronized override fun load(host: HostIdentity): String? {
        val target = file(host)
        if (!target.baseFile.exists()) return null
        val saved = read(target)
        val base64 = Base64.getDecoder()
        val plaintext = CredentialCipher.open(encryptionKey(false), host, base64.decode(saved.getString("iv")),
            base64.decode(saved.getString("ciphertext")))
        return try { plaintext.toString(Charsets.UTF_8) } finally { plaintext.fill(0) }
    }

    @Synchronized fun remove(host: HostIdentity) {
        val file = file(host)
        file.delete()
        check(!file.baseFile.exists())
        if (lastPane.getString("gateway", null) == CredentialCipher.id(host)) lastPane.edit().clear().apply()
    }

    @Synchronized internal fun remember(host: HostIdentity, hostId: String, paneId: String) {
        if (!file(host).baseFile.exists()) return
        lastPane.edit().putString("gateway", CredentialCipher.id(host)).putString("host", hostId)
            .putString("pane", paneId).apply()
    }

    @Synchronized internal fun rememberedPane(): LastPane? {
        val gateway = lastPane.getString("gateway", null) ?: return null
        val host = lastPane.getString("host", null) ?: return null
        val pane = lastPane.getString("pane", null) ?: return null
        return LastPane(gateway, host, pane)
    }

    @Synchronized fun cleanSpikeCredentials() {
        AtomicFile(File(noBackup, "gateway-session.json")).delete()
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        if (keyStore.containsAlias("beardr-gateway-session-v1")) keyStore.deleteEntry("beardr-gateway-session-v1")
    }

    @Synchronized fun hosts(): List<HostIdentity> = storedHosts(directory) { read(AtomicFile(it)) }
}

internal fun storedHosts(directory: File, read: (File) -> JSONObject): List<HostIdentity> =
    directory.listFiles().orEmpty().mapNotNull { item ->
        if (!item.name.matches(Regex("[a-f0-9]{64}\\.json"))) return@mapNotNull null
        runCatching {
            val data = read(item)
            HostIdentity.parse(data.getString("origin"), data.optString("fingerprint").ifEmpty { null })
                ?.takeIf { "${CredentialCipher.id(it)}.json" == item.name }
        }.getOrNull()
    }.sortedBy { it.origin }
