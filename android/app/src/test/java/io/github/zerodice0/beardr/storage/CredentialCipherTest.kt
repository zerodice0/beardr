package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import org.junit.Assert.*
import org.junit.Test
import javax.crypto.AEADBadTagException
import javax.crypto.spec.SecretKeySpec

class CredentialCipherTest {
    @Test fun publicOriginKeepsExistingFileIdAndAssociatedData() {
        val host = HostIdentity.parse("https://example.test/")!!
        assertEquals("cdc401d3f7f5859bdb34926ef62cfe7a12a16a90f57a479e6e8a3c792f7abb95", CredentialCipher.id(host))
        assertArrayEquals("beardr:app-v1\u000001010101010101010101010101010101\u0000tailscale\u0000https://example.test\u0000".encodeToByteArray(),
            CredentialCipher.scope(host, "01".repeat(16)))
    }

    @Test fun lanAddressCanMoveButHostIdAndPinCannot() {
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
        val next = host.lanAddress("https://172.16.0.1:8443")!!
        assertEquals(CredentialCipher.id(host), CredentialCipher.id(next))
        assertArrayEquals(token, CredentialCipher.open(key, next, hostId, iv, encrypted))
        for (other in listOf(HostIdentity.parse("https://10.0.0.1", "cd".repeat(32))!!,
            HostIdentity.parse("https://example.test")!!)) {
            assertNotEquals(CredentialCipher.id(host), CredentialCipher.id(other))
            assertThrows(AEADBadTagException::class.java) { CredentialCipher.open(key, other, hostId, iv, encrypted) }
        }
        val public = HostIdentity.parse("https://example.test")!!
        val (publicIv, publicCipher) = CredentialCipher.seal(key, public, hostId, token)
        assertThrows(AEADBadTagException::class.java) {
            CredentialCipher.open(key, HostIdentity.parse("https://other.test")!!, hostId, publicIv, publicCipher)
        }
        encrypted[0] = (encrypted[0].toInt() xor 1).toByte()
        assertThrows(AEADBadTagException::class.java) { CredentialCipher.open(key, host, hostId, iv, encrypted) }
    }
}
