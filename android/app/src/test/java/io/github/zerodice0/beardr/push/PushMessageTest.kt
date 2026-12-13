package io.github.zerodice0.beardr.push

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.math.BigInteger
import java.nio.ByteBuffer
import java.security.KeyFactory
import java.security.spec.ECPrivateKeySpec
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec
import java.security.spec.ECPoint
import java.security.spec.ECPublicKeySpec

internal class PushMessageTest {
    @get:Rule val tmp = TemporaryFolder()
    private val host = "a".repeat(32)
    private val id = "b".repeat(32)
    private val now = 2000000L
    private val privateKey = KeyFactory.getInstance("EC").generatePrivate(ECPrivateKeySpec(
        BigInteger(1, pushBytes("q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94")), PushEncryption.curve))
    private val keys = PushKeys(pushBytes("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
        privateKey.encoded, pushBytes("BTBZMqHH6r4Tts7J_aSIgg"))

    @Test fun rfc8291AppendixA() {
        val vector = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml" +
            "mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT" +
            "pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        assertEquals("When I grow up, I want to be a watermelon", keys.decrypt(vector).decodeToString())
    }

    @Test fun rejectsUnknownIdTamperingWrongHostAndTimesOutsideWindow() {
        val store = fileState(tmp.newFile())
        seed(store)
        var count = 0
        fun receive(id: String, message: String) = receivePush(store, id, message, now) { _, _, _ -> count++ }
        val valid = encrypt(payload())
        receive("f".repeat(32), valid)
        receive(id, pushB64(pushBytes(valid).also { it[it.lastIndex] = (it.last() + 1).toByte() }))
        receive(id, encrypt(payload(hostId = "e".repeat(32))))
        receive(id, encrypt(payload(sent = now - 331)))
        receive(id, encrypt(payload(sent = now + 31)))
        assertEquals(0, count)
        receive(id, encrypt(payload(sent = now - 330)))
        receive(id, encrypt(payload(sent = now + 30, nonce = "3".repeat(32))))
        assertEquals(2, count)
    }

    @Test fun persistsReplayDecisionBeforeDisplayAcrossConcurrentCallsAndRestart() {
        val file = tmp.newFile()
        val store = fileState(file)
        seed(store)
        val count = AtomicInteger()
        val encoded = encrypt(payload())
        val ready = CountDownLatch(1)
        val workers = List(8) {
            Thread { ready.await(); receivePush(store, id, encoded, now) { _, _, _ -> count.incrementAndGet() } }.apply { start() }
        }
        ready.countDown()
        workers.forEach { it.join() }
        assertEquals(1, count.get())
        val restored = fileState(file)
        // Same authenticated nonce with a different timestamp still cannot display within 10 minutes.
        receivePush(restored, id, encrypt(payload(sent = now + 599)), now + 599) { _, _, _ -> count.incrementAndGet() }
        assertEquals(1, count.get())
        receivePush(restored, id, encrypt(payload(sent = now + 600)), now + 600) { _, _, _ -> count.incrementAndGet() }
        assertEquals(2, count.get())
    }

    @Test fun summaryWithoutMachineOrPaneIsAcceptedWithoutAPaneTarget() {
        val store = fileState(tmp.newFile())
        seed(store)
        val summary = payload().put("machine_id", JSONObject.NULL).put("pane_id", JSONObject.NULL)
        var accepted: PushMessage? = null
        receivePush(store, id, encrypt(summary), now) { _, _, message -> accepted = message }
        assertNotNull(accepted)
        assertNull(accepted?.machine)
        assertNull(accepted?.pane)
    }

    @Test fun sharedGatewayVectorsWhenPresent() {
        val file = File(System.getProperty("beardr.pushRelayCases") ?: "../frontend/tests/fixtures/push-relay-vectors.json")
        org.junit.Assume.assumeTrue("Gateway vector fixture not present", file.isFile)
        val fixture = JSONObject(file.readText())
        val secret = KeyFactory.getInstance("EC").generatePrivate(ECPrivateKeySpec(
            BigInteger(1, pushBytes(fixture.getString("private_key"))), PushEncryption.curve))
        val receiver = PushKeys(pushBytes(fixture.getString("p256dh")), secret.encoded, pushBytes(fixture.getString("auth")))
        val cases = fixture.getJSONArray("cases")
        for (index in 0 until cases.length()) {
            val item = cases.getJSONObject(index)
            val plaintext = runCatching { receiver.decrypt(item.getString("ciphertext")) }.getOrNull()
            if (item.getString("expected") == "authentication_failed") assertNull(plaintext)
            else {
                val expected = item.getJSONObject("plaintext")
                val actual = JSONObject(checkNotNull(plaintext).decodeToString())
                assertEquals(expected.length(), actual.length())
                for (name in expected.keys()) assertEquals(expected.get(name), actual.get(name))
                val accepted = runCatching { PushMessage.parse(plaintext, fixture.getString("host_id"), fixture.getLong("now")) }.isSuccess
                assertEquals(item.getString("name"), item.getString("expected") == "accept", accepted)
            }
            println("Shared push vector passed: ${item.getString("name")}")
        }
    }

    private fun seed(store: PushState) = store.change {
        it.copy(slots = mapOf("local" to PushSlot(host, linked = true, registration =
            PushRegistration(RelayRegistration(id, "c".repeat(64), "d".repeat(64)), keys, "hash"))))
    }

    private fun fileState(file: File) = PushState({ file.readText().takeIf(String::isNotEmpty)?.let { PushBookCodec.decode(JSONObject(it)) }
        ?: PushBook() }, { file.writeText(PushBookCodec.encode(it).toString()) })

    @Test fun approvalOfferIsReadOnlyWhenWellFormedAndNeverBlocksTheAlert() {
        val rid = "0123456789abcdef0123456789abcdef"
        fun parse(approval: Any?) = PushMessage.parse(
            payload().apply { if (approval != null) put("approval", approval) }.toString().encodeToByteArray(), host, now)
        assertNull(parse(null).approval)
        val ok = parse(JSONObject().put("request_id", rid).put("expires_at_ms", 1_900_000_000_000L))
        assertEquals(ApprovalOffer(rid, 1_900_000_000_000L), ok.approval)
        assertTrue(ok.approval!!.active(1_899_999_999_999L))
        assertFalse(ok.approval!!.active(1_900_000_000_000L))
        for (bad in listOf(
            JSONObject().put("request_id", rid.uppercase()).put("expires_at_ms", 5L),
            JSONObject().put("request_id", "short").put("expires_at_ms", 5L),
            JSONObject().put("request_id", rid).put("expires_at_ms", 0L),
            JSONObject().put("request_id", rid).put("expires_at_ms", "5"),
            JSONObject().put("request_id", rid).put("expires_at_ms", 5L).put("key", "y"),
            JSONObject().put("request_id", rid),
            "text",
        )) {
            val message = parse(bad)
            assertNull(bad.toString(), message.approval)
            assertEquals("done", message.body)
        }
        // Controls need a pane to act on.
        val noPane = JSONObject().put("host_id", host).put("sent_at", now).put("nonce", "1".repeat(32))
            .put("title", "t").put("body", "b").put("tag", "beardr-summary")
            .put("approval", JSONObject().put("request_id", rid).put("expires_at_ms", 5L))
        assertNull(PushMessage.parse(noPane.toString().encodeToByteArray(), host, now).approval)
    }

    private fun payload(hostId: String = host, sent: Long = now, nonce: String = "1".repeat(32)) = JSONObject()
        .put("host_id", hostId).put("sent_at", sent).put("nonce", nonce)
        .put("title", "pane").put("body", "done").put("tag", "local/pane").put("machine_id", "local").put("pane_id", "pane")

    private fun encrypt(payload: JSONObject): String {
        val sender = PushKeys.generate()
        val key = KeyFactory.getInstance("EC")
        val public = key.generatePublic(ECPublicKeySpec(ECPoint(BigInteger(1, keys.publicPoint.copyOfRange(1, 33)),
            BigInteger(1, keys.publicPoint.copyOfRange(33, 65))), PushEncryption.curve))
        val agreement = KeyAgreement.getInstance("ECDH").apply {
            init(key.generatePrivate(java.security.spec.PKCS8EncodedKeySpec(sender.privateDer))); doPhase(public, true)
        }
        fun mac(key: ByteArray, data: ByteArray) = Mac.getInstance("HmacSHA256").apply { init(SecretKeySpec(key, "HmacSHA256")) }.doFinal(data)
        val salt = ByteArray(16) { it.toByte() }
        val material = mac(mac(keys.auth, agreement.generateSecret()),
            "WebPush: info\u0000".encodeToByteArray() + keys.publicPoint + sender.publicPoint + byteArrayOf(1))
        val prk = mac(salt, material)
        val cek = mac(prk, "Content-Encoding: aes128gcm\u0000\u0001".encodeToByteArray()).copyOf(16)
        val nonce = mac(prk, "Content-Encoding: nonce\u0000\u0001".encodeToByteArray()).copyOf(12)
        val encrypted = Cipher.getInstance("AES/GCM/NoPadding").run {
            init(Cipher.ENCRYPT_MODE, SecretKeySpec(cek, "AES"), GCMParameterSpec(128, nonce))
            doFinal(payload.toString().encodeToByteArray() + byteArrayOf(2, 0))
        }
        return pushB64(salt + ByteBuffer.allocate(4).putInt(4096).array() + byteArrayOf(65) + sender.publicPoint + encrypted)
    }
}
