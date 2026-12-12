package io.github.zerodice0.beardr.connection

import java.io.File
import java.security.KeyFactory
import java.security.Signature
import java.security.spec.X509EncodedKeySpec
import java.util.Base64
import okhttp3.Headers
import okio.ByteString.Companion.toByteString
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class AppSignatureTest {
    private val fixture = JSONObject(File(requireNotNull(System.getProperty("beardr.appAuthCases"))).readText())
    private val keyId = fixture.getString("keyid")
    private val spki = Base64.getUrlDecoder().decode(fixture.getString("public_key_spki_base64url"))
    private val key = KeyFactory.getInstance("EC").generatePublic(X509EncodedKeySpec(spki))
    private val valid = rows("valid").associateBy { it.getString("id") }

    private fun rows(field: String) = fixture.getJSONArray(field).let { array ->
        List(array.length(), array::getJSONObject)
    }
    private fun decode(value: String) = Base64.getDecoder().decode(value)
    private fun headers(row: JSONObject) = Headers.Builder().apply {
        val values = row.getJSONObject("headers")
        values.keys().forEach { add(it, values.getString(it)) }
    }

    private fun canonical(method: String, path: String, headers: Headers): AppSignature.Canonical {
        val input = requireNotNull(headers["signature-input"])
        val created = input.substringAfter(";created=").substringBefore(';').toLong()
        val nonce = input.substringAfter(";nonce=\"").substringBefore('"')
        return AppSignature.canonical(method, path, headers, created, nonce, keyId)
    }

    private fun verifies(bytes: ByteArray, der: ByteArray) = Signature.getInstance("SHA256withECDSA").run {
        initVerify(key); update(bytes); verify(der)
    }

    @Test fun reproducesSharedGatewayVectors() {
        assertEquals(keyId, AppSignature.keyId(spki))
        for ((id, row) in valid) {
            val headers = headers(row).build()
            val canonical = canonical(row.getString("method"), row.getString("target"), headers)
            assertEquals(id, headers["signature-input"], canonical.input)
            assertEquals(id, row.getString("signature_base"), canonical.message.decodeToString())
            assertEquals(id, headers["content-digest"], AppSignature.digest(decode(row.getString("body_base64")).toByteString()))
            val der = decode(row.getString("signature_der_base64"))
            val raw = decode(row.getString("signature_raw_base64"))
            assertArrayEquals(id, raw, AppSignature.derToRaw(der))
            assertArrayEquals(id, der, AppSignature.rawToDer(raw))
            assertTrue(id, verifies(canonical.message, der))
        }
    }

    @Test fun mutationsFailProfileChecksOrNoLongerMatchSignedBytes() {
        fun accepted(method: String, target: String, headers: Headers, bodyBase64: String): Boolean {
            val signed = canonical(method, target, headers)
            val signature = headers.values("signature").single()
            require(signature.startsWith("beardr=:") && signature.endsWith(":"))
            val body = decode(bodyBase64)
            return signed.input == headers["signature-input"] && AppSignature.digest(body.toByteString()) == headers["content-digest"] &&
                verifies(signed.message, AppSignature.rawToDer(decode(signature.removePrefix("beardr=:").dropLast(1))))
        }
        for ((id, row) in valid) assertTrue(id, accepted(row.getString("method"), row.getString("target"),
            headers(row).build(), row.getString("body_base64")))
        for (mutation in rows("reject")) {
            val row = valid.getValue(mutation.getString("from"))
            val fields = headers(row)
            for ((action, set) in listOf("header_set" to true, "header_append" to false)) {
                val update = mutation.optJSONArray(action) ?: continue
                val name = update.getString(0)
                val value = update.getString(1)
                if (set) fields.set(name, value) else fields.add(name, value)
            }
            val matches = runCatching {
                accepted(mutation.optString("method", row.getString("method")),
                    mutation.optString("target", row.getString("target")), fields.build(),
                    mutation.optString("body_base64", row.getString("body_base64")))
            }.getOrDefault(false)
            assertFalse(mutation.getString("id"), matches)
        }
        for (row in rows("reject_der")) {
            assertThrows(row.getString("id"), IllegalArgumentException::class.java) {
                AppSignature.derToRaw(decode(row.getString("der_base64")))
            }
        }
    }

    @Test fun catalogOnlySignsGetWithoutQuery() {
        assertEquals("/api/catalog", AppSignature.route("GET", "/api/catalog").path)
        for (target in listOf("/api/catalog?", "/api/catalog?hostId=local")) {
            assertThrows(IllegalArgumentException::class.java) { AppSignature.route("GET", target) }
        }
        assertThrows(IllegalArgumentException::class.java) { AppSignature.route("POST", "/api/catalog") }
    }
}
