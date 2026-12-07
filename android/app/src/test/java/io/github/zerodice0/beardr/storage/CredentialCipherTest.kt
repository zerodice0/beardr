package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import org.junit.Assert.*
import org.junit.Test
import javax.crypto.AEADBadTagException
import javax.crypto.spec.SecretKeySpec

class CredentialCipherTest {
    @Test fun roundTripAndRejectCrossOriginOrPin() {
        val pin = "ab".repeat(32)
        val host = HostIdentity.parse("https://10.0.0.1", pin)!!
        val key = SecretKeySpec(ByteArray(32) { it.toByte() }, "AES")
        val token = "synthetic-test-token".toByteArray()
        val hostId = "12".repeat(16)
        val (iv, encrypted) = CredentialCipher.seal(key, host, hostId, token)
        val (anotherIv, _) = CredentialCipher.seal(key, host, hostId, token)
        assertFalse(iv.contentEquals(anotherIv))
        assertArrayEquals(token, CredentialCipher.open(key, host, hostId, iv, encrypted))
        assertThrows(AEADBadTagException::class.java) {
            CredentialCipher.open(key, host, "34".repeat(16), iv, encrypted)
        }
        for (other in listOf(HostIdentity.parse("https://10.0.0.1", "cd".repeat(32))!!,
            HostIdentity.parse("https://10.0.0.1")!!, HostIdentity.parse("https://10.0.0.1:8443", pin)!!)) {
            assertNotEquals(CredentialCipher.id(host), CredentialCipher.id(other))
            assertThrows(AEADBadTagException::class.java) { CredentialCipher.open(key, other, hostId, iv, encrypted) }
        }
        encrypted[0] = (encrypted[0].toInt() xor 1).toByte()
        assertThrows(AEADBadTagException::class.java) { CredentialCipher.open(key, host, hostId, iv, encrypted) }
    }
}
