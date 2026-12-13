package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.AppSignature
import org.json.JSONObject
import java.math.BigInteger
import java.nio.ByteBuffer
import java.security.AlgorithmParameters
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.security.spec.ECParameterSpec
import java.security.spec.ECPoint
import java.security.spec.ECPublicKeySpec
import java.security.spec.PKCS8EncodedKeySpec
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

internal fun pushB64(bytes: ByteArray): String = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
internal fun pushBytes(value: String): ByteArray = Base64.getUrlDecoder().decode(value).also { require(pushB64(it) == value) }

// Kept separately from the signing key and sealed at rest by Android Keystore.
internal class PushKeys(val publicPoint: ByteArray, val privateDer: ByteArray, val auth: ByteArray) {
    fun decrypt(encoded: String): ByteArray {
        require(encoded.length <= 4000)
        val key = KeyFactory.getInstance("EC").generatePrivate(PKCS8EncodedKeySpec(privateDer))
        return PushEncryption.decrypt(pushBytes(encoded), publicPoint, key, auth)
    }

    companion object {
        fun generate(): PushKeys {
            val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
            val point = (pair.public as ECPublicKey).w
            fun coordinate(value: BigInteger) = value.toByteArray().let { bytes ->
                ByteArray(32 - minOf(bytes.size, 32)) + bytes.takeLast(32).toByteArray()
            }
            return PushKeys(byteArrayOf(4) + coordinate(point.affineX) + coordinate(point.affineY), pair.private.encoded,
                ByteArray(16).also(SecureRandom()::nextBytes))
        }
    }
}

internal object PushEncryption {
    val curve: ECParameterSpec by lazy {
        AlgorithmParameters.getInstance("EC").apply { init(ECGenParameterSpec("secp256r1")) }
            .getParameterSpec(ECParameterSpec::class.java)
    }

    // RFC 8291 allows only one RFC 8188 record. Authenticate before inspecting its final delimiter.
    fun decrypt(message: ByteArray, receiver: ByteArray, privateKey: PrivateKey, auth: ByteArray): ByteArray {
        require(message.size >= 103 && receiver.size == 65 && auth.size == 16)
        val recordSize = ByteBuffer.wrap(message, 16, 4).int.toLong() and 0xffffffffL
        require(message[20].toInt() == 65 && message.size - 86 <= recordSize)
        val sender = message.copyOfRange(21, 86)
        require(sender[0].toInt() == 4)
        val point = ECPoint(BigInteger(1, sender.copyOfRange(1, 33)), BigInteger(1, sender.copyOfRange(33, 65)))
        val publicKey = KeyFactory.getInstance("EC").generatePublic(ECPublicKeySpec(point, curve))
        val shared = KeyAgreement.getInstance("ECDH").apply { init(privateKey); doPhase(publicKey, true) }.generateSecret()
        val ikm = expand(hmac(auth, shared), "WebPush: info\u0000".encodeToByteArray() + receiver + sender, 32)
        val prk = hmac(message.copyOfRange(0, 16), ikm)
        val cek = expand(prk, "Content-Encoding: aes128gcm\u0000".encodeToByteArray(), 16)
        val nonce = expand(prk, "Content-Encoding: nonce\u0000".encodeToByteArray(), 12)
        val plaintext = Cipher.getInstance("AES/GCM/NoPadding").run {
            init(Cipher.DECRYPT_MODE, SecretKeySpec(cek, "AES"), GCMParameterSpec(128, nonce))
            doFinal(message, 86, message.size - 86)
        }
        val delimiter = plaintext.indexOfLast { it != 0.toByte() }
        require(delimiter >= 0 && plaintext[delimiter].toInt() == 2)
        return plaintext.copyOf(delimiter)
    }

    private fun expand(prk: ByteArray, info: ByteArray, size: Int) = hmac(prk, info + 1.toByte()).copyOf(size)
    private fun hmac(key: ByteArray, input: ByteArray) = Mac.getInstance("HmacSHA256").run {
        init(SecretKeySpec(key, "HmacSHA256")); doFinal(input)
    }
}

/** A live request the agent raised. It names the request but carries none of its content. */
internal data class ApprovalOffer(val requestId: String, val expiresAtMs: Long) {
    fun active(nowMs: Long) = nowMs < expiresAtMs
}

internal data class PushMessage(val title: String, val body: String, val tag: String, val machine: String?, val pane: String?, val nonce: String,
    val state: String? = null, val changedUs: Long? = null, val approval: ApprovalOffer? = null) {
    companion object {
        // A malformed or unusable offer only removes the buttons; the alert itself still shows.
        private fun offer(data: JSONObject, machine: String?, pane: String?): ApprovalOffer? = runCatching {
            if (data.isNull("approval") || machine == null || pane == null) return null
            val row = data.getJSONObject("approval")
            val id = row.get("request_id") as String
            val expires = when (val value = row.get("expires_at_ms")) {
                is Int -> value.toLong()
                is Long -> value
                else -> return null
            }
            if (row.length() != 3 || row.opt("v") != 2 || !AppSignature.hex(id, 32) || expires <= 0) return null
            ApprovalOffer(id, expires)
        }.getOrNull()

        fun parse(bytes: ByteArray, hostId: String, now: Long): PushMessage {
            val data = JSONObject(bytes.decodeToString(throwOnInvalidSequence = true))
            require(data.get("host_id") == hostId)
            val timestamp = when (val value = data.get("sent_at")) {
                is Int -> value.toLong()
                is Long -> value
                else -> error("Invalid push timestamp")
            }
            require(timestamp in now - 330..now + 30)
            val nonce = data.get("nonce") as String
            require(AppSignature.hex(nonce, 32))
            fun required(name: String) = (data.get(name) as String).also { require(it.isNotBlank()) }
            fun optional(name: String) = if (data.isNull(name)) null else required(name)
            val machine = optional("machine_id")
            val pane = optional("pane_id")
            require((machine == null) == (pane == null))
            val state = optional("state")
            val tag = required("tag")
            val changedUs = if (state != null) {
                require(state in setOf("working", "blocked", "done", "cancel"))
                require(machine != null && tag == "$machine/$pane")
                val time = (data.get("changed_us") as Number).toLong()
                require(time / 1_000_000 in timestamp - 360..timestamp)
                time
            } else null
            return PushMessage(required("title"), required("body"), tag, machine, pane, nonce, state, changedUs,
                offer(data, machine, pane))
        }
    }
}
