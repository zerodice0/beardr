package io.github.zerodice0.beardr.connection

import org.junit.Assert.*
import org.junit.Test
import java.net.URLEncoder
import java.util.Base64

class PairingTest {
    private val secret = Base64.getUrlEncoder().withoutPadding().encodeToString(ByteArray(16) { it.toByte() })
    private val pin = "ab".repeat(32)
    private fun lan(address: String, value: String = secret, fp: String = pin) =
        "beardr://pair?v=1&u=${URLEncoder.encode(address, "UTF-8")}&c=$value&fp=$fp"

    @Test fun scansWebAndCanonicalizesOrigin() {
        val scan = Pairing.scan("https://Example.test:443/#pair=$secret")!!
        assertEquals("https://example.test", scan.host.origin)
        assertEquals(secret, scan.secret)
        assertEquals(PairingKind.WEB_QR, scan.kind)
        assertTrue(scan.external)
        assertEquals(QrResult.Legacy, Pairing.classifyQr("https://example.test/#pair=012345"))
        assertFalse(scan.toString().contains(secret))
    }

    @Test fun rejectsUnsafeOrAmbiguousWebQr() {
        listOf("http://example.test/#pair=$secret", "https://user@example.test/#pair=$secret",
            "https://example.test/path#pair=$secret", "https://example.test/?q=1#pair=$secret",
            "https://example.test/#pair=012345", "https://example.test/#pair=$secret=",
            "https://example.test/#pair=${secret.dropLast(1)}R", "https://example.test/#pair=$secret&x=1").forEach {
            assertNull(it.substringBefore('#'), Pairing.scan(it))
        }
    }

    @Test fun acceptsLanOnlyForPrivateCanonicalV4AndValidPin() {
        assertEquals(pin, Pairing.scan(lan("https://192.168.0.1:8443", fp = pin.uppercase()))?.host?.fingerprint)
        assertNotNull(Pairing.scan(lan("https://172.16.0.1")))
        assertNotNull(Pairing.scan(lan("https://10.0.0.1")))
        listOf("https://172.32.0.1", "https://100.64.0.1", "https://127.0.0.1", "https://169.254.0.1",
            "https://010.0.0.1", "https://[fc00::1]", "https://host.test", "http://10.0.0.1").forEach {
            assertNull(it, Pairing.scan(lan(it)))
        }
        assertNull(Pairing.scan(lan("https://10.0.0.1", fp = "broken")))
        assertNull(Pairing.scan(lan("https://10.0.0.1", value = "012345")))
        assertNull(Pairing.scan(lan("https://10.0.0.1") + "&c=$secret"))
    }

    @Test fun deepLinkCannotCarrySecrets() {
        assertEquals("https://example.test", Pairing.addLink("beardr://add?u=https%3A%2F%2Fexample.test")?.origin)
        assertNull(Pairing.addLink("beardr://add?u=https%3A%2F%2Fexample.test&c=$secret"))
        assertNull(Pairing.addLink("beardr://add?u=https%3A%2F%2Fexample.test%2F%23pair%3D$secret"))
        assertNull(Pairing.addLink(lan("https://10.0.0.1")))
    }

    @Test fun manualAcceptsExactlySixAsciiDigits() {
        assertNotNull(Pairing.manual("https://example.test", "012345"))
        assertNull(Pairing.manual("https://example.test", "0123456"))
        assertNull(Pairing.manual("https://example.test", "０１２３４５"))
        assertNull(Pairing.manual("http://example.test", "012345"))
    }
}
