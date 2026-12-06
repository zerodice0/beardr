package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal object CredentialCipher {
    private fun scope(host: HostIdentity) = "beardr:v2\u0000${host.origin}\u0000${host.fingerprint.orEmpty()}".toByteArray()
    fun id(host: HostIdentity) = MessageDigest.getInstance("SHA-256").digest(scope(host)).toHex()
    fun seal(key: SecretKey, host: HostIdentity, value: ByteArray): Pair<ByteArray, ByteArray> {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        cipher.updateAAD(scope(host))
        return cipher.iv to cipher.doFinal(value)
    }
    fun open(key: SecretKey, host: HostIdentity, iv: ByteArray, encrypted: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, iv))
        cipher.updateAAD(scope(host))
        return cipher.doFinal(encrypted)
    }
}

internal fun ByteArray.toHex() = joinToString("") { "%02x".format(it) }
