package io.github.zerodice0.beardr.storage

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.RecentPaneId
import io.github.zerodice0.beardr.connection.RecentPanes
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import java.util.Base64
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

sealed interface StoredCredential {
    data object Legacy : StoredCredential

    // A generated toString() must not expose the token.
    class App(val hostId: String, val deviceId: String, val keyId: String, val token: String) : StoredCredential {
        init {
            require(hostId.matches(Regex("[a-f0-9]{32}")) && deviceId.matches(Regex("[a-f0-9]{32}")))
            require(keyId.matches(Regex("[a-f0-9]{64}")) && token.matches(Regex("[a-f0-9]{64}")))
        }
    }
}

interface CredentialStore {
    fun save(host: HostIdentity, credential: StoredCredential.App)
    fun load(host: HostIdentity): StoredCredential?
    fun moveLanAddress(previous: HostIdentity, next: HostIdentity, credential: StoredCredential.App)
}

class IdentityStore(context: Context) : CredentialStore {
    private val noBackup = context.noBackupFilesDir
    private val directory = File(noBackup, "hosts")
    private val lastPane = context.getSharedPreferences("last-pane", Context.MODE_PRIVATE)
    private val paneHistory = LastPaneHistory { lastPane.getString(it, null) }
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

    private fun routeKey(host: HostIdentity) = "gateway-id:${CredentialCipher.id(host)}"

    internal fun gatewayId(host: HostIdentity): String? = lastPane.getString(routeKey(host), null)
        ?.takeIf { it.matches(Regex("[a-f0-9]{64}")) }

    internal fun rememberGateway(host: HostIdentity, id: String?) {
        lastPane.edit().putString(routeKey(host), id).apply()
    }

    @Synchronized override fun save(host: HostIdentity, credential: StoredCredential.App) {
        val plaintext = JSONObject().put("deviceId", credential.deviceId).put("keyId", credential.keyId)
            .put("token", credential.token).toString().encodeToByteArray()
        val (iv, encrypted) = try { CredentialCipher.seal(encryptionKey(true), host, credential.hostId, plaintext) }
            finally { plaintext.fill(0) }
        val base64 = Base64.getEncoder()
        val saved = JSONObject().put("origin", host.origin).put("fingerprint", host.fingerprint)
            .put("version", "app-v1").put("hostId", credential.hostId)
            .put("iv", base64.encodeToString(iv)).put("ciphertext", base64.encodeToString(encrypted))
        rememberGateway(host, null)
        write(file(host), saved)
    }

    private fun write(target: AtomicFile, saved: JSONObject) {
        val bytes = saved.toString().encodeToByteArray()
        val stream = target.startWrite()
        try {
            stream.write(bytes)
            target.finishWrite(stream)
        } catch (error: Exception) {
            target.failWrite(stream)
            throw error
        }
        // AtomicFile can log a failed rename without throwing. Verify the committed file.
        check(target.readFully().contentEquals(bytes))
    }

    @Synchronized override fun load(host: HostIdentity): StoredCredential? {
        val target = file(host)
        if (!target.baseFile.exists()) return null
        val saved = read(target)
        // LAN filenames follow the pin, not the address. This also finds a registration when re-pairing at a new address.
        val savedHost = if (host.fingerprint == null) host else HostIdentity.parse(saved.getString("origin"), host.fingerprint)
        check(savedHost != null)
        legacyMarker(savedHost, saved)?.let { write(target, it); return StoredCredential.Legacy }
        if (saved.optString("version") == LEGACY_REMOVED) return StoredCredential.Legacy
        check(saved.getString("version") == "app-v1")
        val hostId = saved.getString("hostId")
        check(hostId.matches(Regex("[a-f0-9]{32}")))
        val base64 = Base64.getDecoder()
        val plaintext = CredentialCipher.open(encryptionKey(false), host, hostId, base64.decode(saved.getString("iv")),
            base64.decode(saved.getString("ciphertext")))
        return try {
            val app = JSONObject(plaintext.decodeToString())
            StoredCredential.App(hostId, app.getString("deviceId"), app.getString("keyId"), app.getString("token"))
        } finally { plaintext.fill(0) }
    }

    @Synchronized override fun moveLanAddress(previous: HostIdentity, next: HostIdentity, credential: StoredCredential.App) {
        check(previous.fingerprint != null && previous.fingerprint == next.fingerprint)
        val target = file(previous)
        val saved = read(target)
        check(saved.getString("origin") == previous.origin)
        val current = load(previous) as? StoredCredential.App
        check(current != null && current.hostId == credential.hostId && current.deviceId == credential.deviceId &&
            current.keyId == credential.keyId && current.token == credential.token)
        write(target, saved.put("origin", next.origin))
    }

    @Synchronized fun remove(host: HostIdentity) {
        val credential = runCatching { load(host) }.getOrNull() as? StoredCredential.App
        val file = file(host)
        removeStoredCredential(credential, deleteKey = { DeviceSigningKey(it).delete() }) {
            file.delete()
            check(!file.baseFile.exists())
        }
        lastPane.edit().remove(routeKey(host)).apply { paneHistory.removedKeys(CredentialCipher.id(host)).forEach { remove(it) } }.apply()
    }

    @Synchronized internal fun remember(host: HostIdentity, hostId: String, paneId: String) {
        if (!file(host).baseFile.exists()) return
        val pane = LastPane(CredentialCipher.id(host), hostId, paneId)
        lastPane.edit().apply { paneHistory.updated(pane).forEach { (key, value) -> putString(key, value) } }.apply()
    }

    @Synchronized internal fun rememberedPane(host: HostIdentity? = null): LastPane? =
        if (host == null) paneHistory.latest() else paneHistory.forGateway(CredentialCipher.id(host))

    @Synchronized internal fun recentPanes(host: HostIdentity, now: Long = System.currentTimeMillis()): RecentPanes =
        updateRecent(host) { it.pruned(now) }

    @Synchronized internal fun rememberRecentPane(host: HostIdentity, pane: RecentPaneId,
        now: Long = System.currentTimeMillis()): RecentPanes = updateRecent(host) { it.viewed(pane, now) }

    @Synchronized internal fun forgetRecentPanes(host: HostIdentity, panes: Set<RecentPaneId>,
        now: Long = System.currentTimeMillis()): RecentPanes = updateRecent(host) { it.pruned(now).without(panes) }

    private fun updateRecent(host: HostIdentity, update: (RecentPanes) -> RecentPanes): RecentPanes {
        if (!file(host).baseFile.exists()) return RecentPanes()
        val id = CredentialCipher.id(host)
        val key = paneHistory.recentKey(id)
        val before = paneHistory.recent(id)
        val after = update(before)
        if (after != before) lastPane.edit().putString(key, after.encode()).apply()
        return after
    }

    @Synchronized fun cleanSpikeCredentials() {
        AtomicFile(File(noBackup, "gateway-session.json")).delete()
        for (host in hosts()) runCatching {
            val target = file(host)
            legacyMarker(host, read(target))?.let { write(target, it) }
        }
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        listOf("beardr-gateway-session-v1", "beardr-device-ec-v1").forEach { alias ->
            if (keyStore.containsAlias(alias)) keyStore.deleteEntry(alias)
        }
    }

    @Synchronized fun hosts(): List<HostIdentity> = storedHosts(directory) { read(AtomicFile(it)) }
}

internal fun removeStoredCredential(
    credential: StoredCredential.App?,
    deleteKey: (String) -> Unit,
    deleteFile: () -> Unit,
) {
    // Never delete a key inferred from unauthenticated metadata. A persistent Keystore failure must not retain the token.
    if (credential != null) {
        for (attempt in 1..2) {
            try {
                deleteKey(credential.hostId)
                break
            } catch (_: Exception) { /* The file must still be deleted. */ }
        }
    }
    deleteFile()
}

private const val LEGACY_REMOVED = "legacy-removed"

internal fun legacyMarker(host: HostIdentity, saved: JSONObject): JSONObject? {
    check(saved.getString("origin") == host.origin && saved.optString("fingerprint").ifEmpty { null } == host.fingerprint)
    if (saved.has("version")) return null
    return JSONObject().put("origin", host.origin).put("fingerprint", host.fingerprint).put("version", LEGACY_REMOVED)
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
