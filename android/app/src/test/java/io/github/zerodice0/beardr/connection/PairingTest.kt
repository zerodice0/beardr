package io.github.zerodice0.beardr.connection

import org.junit.Assert.*
import org.junit.Test
import org.json.JSONObject
import java.util.Base64

class PairingTest {
    private val secret = Base64.getUrlEncoder().withoutPadding().encodeToString(ByteArray(16) { it.toByte() })
    private val pin = "ab".repeat(32)
    private val lanSecret = Base64.getUrlEncoder().withoutPadding().encodeToString(ByteArray(24) { it.toByte() })
    private fun lanPayload(body: String) = "BEARDR-LAN1 " + Base64.getUrlEncoder().withoutPadding().encodeToString(body.encodeToByteArray())
    private fun lan(address: String, value: String = lanSecret, fp: String = pin) =
        lanPayload(JSONObject(mapOf("u" to address, "c" to value, "fp" to fp)).toString())

    @Test fun acceptsGatewayVectorAndNormalizesOnlyTypedLanAddresses() {
        val vector = JSONObject(java.io.File(checkNotNull(System.getProperty("beardr.lanQr"))).readText())
        val address = vector.getString("u")
        val fingerprint = vector.getString("fp")
        val qr = Pairing.scan(vector.getString("qr"))!!
        assertEquals(address, qr.host.origin)
        assertEquals(fingerprint, qr.host.fingerprint)
        assertEquals(vector.getString("c"), qr.secret)
        assertEquals(qr.host, Pairing.manual(" $address/ ", "012345", fingerprint = fingerprint)?.host)
        assertEquals(qr.host, qr.host.lanAddress(" $address/ "))
        assertNull(Pairing.scan(lan("$address/")))
        assertNull(Pairing.manual("$address//", "012345", fingerprint = fingerprint))
        assertFalse(supportsLan(26)); assertFalse(supportsLan(28)); assertTrue(supportsLan(29))
    }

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
        val input = requireNotNull(Pairing.scan(lan("https://192.168.0.1:8443")))
        assertEquals("https://192.168.0.1:8443", input.host.origin)
        assertEquals(pin, input.host.fingerprint)
        assertEquals(lanSecret, input.secret)
        assertEquals(PairingKind.LAN_QR, input.kind)
        assertFalse(input.external)
        assertNotNull(Pairing.scan(lan("https://172.16.0.1")))
        assertNotNull(Pairing.scan(lan("https://10.0.0.1")))
        listOf("https://172.32.0.1", "https://100.64.0.1", "https://127.0.0.1", "https://169.254.0.1",
            "https://010.0.0.1", "https://[fc00::1]", "https://host.local", "http://10.0.0.1",
            "https://10.0.0.1/", "https://10.0.0.1?q=1", "https://10.0.0.1#f", "https://a@10.0.0.1",
            " https://10.0.0.1", "https://10.0.0.1:", "https://10.0.0.1:0").forEach {
            assertNull(it, Pairing.scan(lan(it)))
        }
        assertNull(Pairing.scan(lan("https://10.0.0.1", fp = "broken")))
        assertNull(Pairing.scan(lan("https://10.0.0.1", fp = pin.uppercase())))
        assertNull(Pairing.scan(lan("https://10.0.0.1", value = "012345")))
        assertNull(Pairing.scan(lan("https://10.0.0.1", value = "X".repeat(31) + "+")))
    }

    @Test fun lanSchemaRejectsMissingExtraOrDuplicateFieldsAndMalformedEncoding() {
        val valid = "\"u\":\"https://10.0.0.1\",\"c\":\"$lanSecret\",\"fp\":\"$pin\""
        listOf("{$valid,\"extra\":\"x\"}", "{$valid,\"c\":\"$lanSecret\"}",
            "{\"u\":\"https://10.0.0.1\",\"c\":\"$lanSecret\",\"\\u0063\":\"$lanSecret\"}",
            "{${valid.substringBefore(",\"fp\"")}}", "{${valid.replace("\"$lanSecret\"", "123")}}",
            "{$valid,}", "{$valid}{}", "[{$valid}]", "{$valid //comment\n}").forEach {
            assertNull(Pairing.scan(lanPayload(it)))
        }
        val qr = lanPayload("{$valid}")
        assertNotNull(Pairing.scan(qr))
        listOf("$qr=", "$qr\n", qr.replace("LAN1 ", "LAN1  "), "BEARDR-LAN1 _w",
            "beardr://pair?v=1&u=https%3A%2F%2F10.0.0.1&c=$lanSecret&fp=$pin").forEach {
            assertNull(Pairing.scan(it))
            assertNull(Pairing.addLink(it))
        }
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
        assertEquals(pin, Pairing.manual("https://10.0.0.1:8443", "012345", fingerprint = pin)?.host?.fingerprint)
        assertNull(Pairing.manual("https://10.0.0.1", "012345"))
        assertNull(Pairing.manual("https://example.test", "012345", fingerprint = pin))
    }
}
