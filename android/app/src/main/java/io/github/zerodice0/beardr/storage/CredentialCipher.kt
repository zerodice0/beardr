package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal object CredentialCipher {
    // Preserve host filenames and saved pane references during the authentication migration.
    fun id(host: HostIdentity) = MessageDigest.getInstance("SHA-256")
        .digest((host.fingerprint?.let { "beardr:lan\u0000$it" }
            ?: "beardr:v2\u0000${host.origin}\u0000").encodeToByteArray()).toHex()

    internal fun scope(host: HostIdentity, hostId: String): ByteArray {
        val peer = host.fingerprint?.let { "lan\u0000$it" } ?: "tailscale\u0000${host.origin}\u0000"
        return "beardr:app-v1\u0000$hostId\u0000$peer".encodeToByteArray()
    }

    fun seal(key: SecretKey, host: HostIdentity, hostId: String, value: ByteArray): Pair<ByteArray, ByteArray> {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        cipher.updateAAD(scope(host, hostId))
        return cipher.iv to cipher.doFinal(value)
    }
    fun open(key: SecretKey, host: HostIdentity, hostId: String, iv: ByteArray, encrypted: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, iv))
        cipher.updateAAD(scope(host, hostId))
        return cipher.doFinal(encrypted)
    }
}

internal fun ByteArray.toHex() = joinToString("") { "%02x".format(it) }
