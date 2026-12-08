package io.github.zerodice0.beardr.connection

import android.os.SystemClock
import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.storage.CredentialStore
import io.github.zerodice0.beardr.storage.DeviceKeyAliasExists
import io.github.zerodice0.beardr.storage.DeviceSigner
import io.github.zerodice0.beardr.storage.DeviceSigningKey
import io.github.zerodice0.beardr.storage.StoredCredential
import io.github.zerodice0.beardr.storage.toHex
import java.io.IOException
import java.security.SecureRandom
import java.util.concurrent.atomic.AtomicBoolean
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.Response
import okio.BufferedSink
import okio.ByteString
import okio.ByteString.Companion.encodeUtf8
import org.json.JSONObject

/** Credentials, request signatures and nonce acquisition share one verified HTTPS transport. */
internal interface GatewayAuth {
    fun restore()
    fun pair(input: PairingInput, send: (Request) -> Response): Boolean
    fun checkSession(body: JSONObject)
    fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response
}

internal class SignedRequestBody(private val bytes: ByteString, private val type: String?) : RequestBody() {
    override fun contentType() = type?.toMediaType()
    override fun contentLength() = bytes.size.toLong()
    override fun isOneShot() = true
    override fun writeTo(sink: BufferedSink) { sink.write(bytes) }
}

internal class AppPayload(val bytes: ByteString, val type: String?)
internal class FilePayload(val digest: String)

// OkHttp can otherwise follow an HTTP 503 with Retry-After: 0 even with connection retries disabled.
// A deliberate auth retry arms the next write only after signing with another nonce.
internal class SignedWrite {
    private val armed = AtomicBoolean(true)
    fun arm() { armed.set(true) }
    fun beforeHeaders() {
        if (!armed.compareAndSet(true, false)) throw IOException("Automatic retry of a signed request was blocked")
    }
}

internal class SignedGatewayAuth(
    private val host: HostIdentity,
    private val store: CredentialStore,
    private val signer: (hostId: String, create: Boolean) -> DeviceSigner = { hostId, create ->
        if (create) DeviceSigningKey.create(hostId) else DeviceSigningKey(hostId)
    },
    private val elapsed: () -> Long = SystemClock::elapsedRealtime,
    private val wallSeconds: () -> Long = { System.currentTimeMillis() / 1000 },
    private val random: SecureRandom = SecureRandom(),
    private val previousHost: HostIdentity? = null,
) : GatewayAuth {
    init { require(previousHost == null || (host.fingerprint != null && host.fingerprint == previousHost.fingerprint)) }
    private class Identity(val hostId: String, val signer: DeviceSigner, val spki: String, val keyId: String)
    private class Registration(val identity: Identity, val credential: StoredCredential.App)
    private data class Nonce(val value: String, val start: Long)
    private data class Time(val seconds: Long, val received: Long, val sent: Long)

    private val base = host.origin.toHttpUrl()
    private val lock = Any()
    private val nonces = ArrayDeque<Nonce>()
    private var correction: Time? = null
    private var registration: Registration? = null

    override fun restore() = synchronized(lock) {
        if (registration != null) return@synchronized
        val credential = when (val saved = storage { store.load(previousHost ?: host) }) {
            is StoredCredential.App -> saved
            StoredCredential.Legacy -> throw GatewayFailure("app_repair_required",
                "앱 인증 방식이 바뀌었습니다. 호스트를 업데이트한 뒤 새 QR이나 코드로 다시 페어링하세요. 사용하지 않는 이전 등록은 호스트의 기기 목록에서 해지할 수 있습니다.")
            null -> throw GatewayFailure("unauthenticated", REPAIR_GUIDANCE)
        }
        val identity = keyOperation { loadIdentity(credential.hostId, create = false) }
        if (identity.keyId != credential.keyId) throw keyFailure()
        registration = Registration(identity, credential)
    }

    override fun checkSession(body: JSONObject) {
        if (body.opt("role") != "app_device") throw appUnsupported()
        val current = synchronized(lock) { registration?.credential }
        if (current == null || body.opt("deviceId") != current.deviceId) {
            throw GatewayFailure("unauthenticated", REPAIR_GUIDANCE)
        }
        if (previousHost != null && previousHost != host) storage { store.moveLanAddress(previousHost, host, current) }
    }

    override fun pair(input: PairingInput, send: (Request) -> Response): Boolean {
        check(input.host == host && previousHost == null)
        val field = when (input.kind) {
            PairingKind.CODE -> "code"
            PairingKind.WEB_QR -> { check(host.fingerprint == null); "secret" }
            PairingKind.LAN_QR -> { check(host.fingerprint != null); "secret" }
        }
        val old = runCatching { store.load(host) as? StoredCredential.App }.getOrNull()
        val identity = newIdentity()
        var saved = false
        try {
            val payload = JSONObject(mapOf(field to input.secret, "label" to "beardr Android", "public_key" to identity.spki))
            val request = jsonRequest(AppSignature.PAIR, payload)
            val result = withNonce(identity, null, request, send, fresh = true) { signed ->
                try { send(signed) } catch (error: IOException) {
                    if (host.fingerprint != null) lanTransportFailure(error)
                        ?.takeIf { it.code == "tls_pin_mismatch" || it.code == "lan_tls_failed" }?.let { throw it }
                    throw pairingUnknown()
                }
            }
            result.use {
                expectResponse(it, Stage.AUTH)
                if (it.code != 201) throw appUnsupported(it.code)
                // A 201 may have consumed the secret and created a registration even if its receipt is unusable.
                if (it.headers("Set-Cookie").isNotEmpty()) throw pairingUnknown(it.code)
                val body = try { authJson(it) } catch (_: IOException) { throw pairingUnknown(it.code) }
                val deviceId = body.opt("device_id") as? String ?: throw pairingUnknown(it.code)
                val token = body.opt("token") as? String ?: throw pairingUnknown(it.code)
                if (!AppSignature.hex(deviceId, 32) || !AppSignature.hex(token, 64) || body.opt("idle_timeout_seconds") != 7_776_000) {
                    throw pairingUnknown(it.code)
                }
                val credential = StoredCredential.App(identity.hostId, deviceId, identity.keyId, token)
                storage(afterPair = true) { store.save(host, credential) }
                saved = true
                synchronized(lock) { registration = Registration(identity, credential); nonces.clear() }
            }
        } finally {
            if (!saved) runCatching { identity.signer.delete() }
        }
        if (old == null || old.hostId == identity.hostId) return true
        // The new address already proved the saved SPKI. Use it for the old registration too;
        // the old address may no longer be reachable. Never sign this request with the new key.
        val revoked = try {
            if (host.fingerprint == null) true else {
                val previous = loadIdentity(old.hostId, create = false)
                check(previous.keyId == old.keyId)
                val request = Request.Builder().url(base.resolve(AppSignature.DEVICE)!!)
                    .delete(SignedRequestBody(ByteString.EMPTY, null)).build()
                withNonce(previous, old.token, request, send, fresh = true, proceed = send).use {
                    verifiedTls(it) && it.code == 204
                }
            }
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            false
        } finally {
            runCatching { signer(old.hostId, false).delete() }
        }
        return revoked
    }

    override fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response {
        checkOrigin(request)
        val current = synchronized(lock) { registration } ?: throw GatewayFailure("unauthenticated", REPAIR_GUIDANCE)
        val socket = request.url.encodedPath in setOf("/api/ws", "/api/graphics")
        return withNonce(current.identity, current.credential.token, request, send, fresh = socket, proceed = proceed)
    }

    private fun withNonce(
        identity: Identity, token: String?, request: Request, send: (Request) -> Response, fresh: Boolean,
        proceed: (Request) -> Response,
    ): Response {
        for (attempt in 0..1) {
            val nonce = (if (!fresh && attempt == 0) takeNonce() else null)
                ?: challenge(identity, token, send, pushRequest = request.url.encodedPath == AppSignature.PUSH)
            val start = elapsed()
            val signed = sign(request, identity, token, nonce)
            val response = proceed(signed)
            try {
                if (attempt == 0 && recover(response, start, allowNonce = true)) {
                    response.close()
                    continue
                }
                if (response.isSuccessful && token != null && !fresh && request.method != "DELETE") {
                    harvest(response, identity, start)
                }
                return response
            } catch (error: Exception) {
                response.close()
                throw error
            }
        }
        error("Unreachable authentication attempt")
    }

    private fun challenge(identity: Identity, token: String?, send: (Request) -> Response, pushRequest: Boolean): String {
        val body = if (token == null) JSONObject(mapOf("purpose" to "pair", "public_key" to identity.spki))
            else JSONObject(mapOf("purpose" to "request"))
        val request = jsonRequest(AppSignature.CHALLENGE, body)
        for (attempt in 0..1) {
            val start = elapsed()
            val nonce = send(sign(request, identity, token, AppSignature.b64url(randomBytes(16)))).use { response ->
                if (attempt == 0 && recover(response, start, allowNonce = false)) return@use null
                if (response.code == 404 || response.code == 405 ||
                    (!pushRequest && response.code == 401 && response.headers("WWW-Authenticate") != listOf("Beardr"))) {
                    throw appUnsupported(response.code)
                }
                expectResponse(response, Stage.AUTH, requireBeardrUnauthorized = pushRequest)
                if (response.code != 200) throw appUnsupported(response.code)
                val json = authJson(response)
                val value = json.opt("nonce") as? String ?: throw appUnsupported(response.code)
                if (!AppSignature.nonce(value, 24) || json.opt("expires_in") != 60 || serverTime(json) == null) {
                    throw appUnsupported(response.code)
                }
                value
            }
            if (nonce != null) return nonce
        }
        error("Unreachable challenge attempt")
    }

    private fun recover(response: Response, start: Long, allowNonce: Boolean): Boolean {
        if (!verifiedTls(response) || response.code != 401 || response.headers("WWW-Authenticate") != listOf("Beardr")) return false
        val error = gatewayError(response) ?: return false
        return when (error.opt("code")) {
            "app_nonce_invalid" -> allowNonce
            "app_clock_skew" -> {
                val seconds = serverTime(error) ?: return false
                synchronized(lock) {
                    if (correction == null || start >= correction!!.sent) correction = Time(seconds, elapsed(), start)
                }
                true
            }
            else -> false
        }
    }

    private fun takeNonce(): String? = synchronized(lock) {
        val now = elapsed()
        while (nonces.isNotEmpty()) {
            val nonce = nonces.removeFirst()
            if (now - nonce.start in 0 until NONCE_MS) return@synchronized nonce.value
        }
        null
    }

    private fun harvest(response: Response, identity: Identity, start: Long) {
        if (!verifiedTls(response)) return
        val value = response.headers(AppSignature.NEXT_NONCE).singleOrNull()?.takeIf { AppSignature.nonce(it, 24) } ?: return
        synchronized(lock) {
            if (registration?.identity !== identity || elapsed() - start !in 0 until NONCE_MS || nonces.any { it.value == value }) return
            if (nonces.size >= 4) nonces.removeFirst()
            nonces.addLast(Nonce(value, start))
        }
    }

    private fun sign(request: Request, identity: Identity, token: String?, nonce: String): Request {
        checkOrigin(request)
        val target = request.url.encodedPath + (request.url.encodedQuery?.let { "?$it" } ?: "")
        val payload = request.tag(AppPayload::class.java)
        val file = request.tag(FilePayload::class.java)
        val digest = file?.digest ?: AppSignature.digest(payload?.bytes ?: ByteString.EMPTY)
        val builder = request.newBuilder().header("Beardr-Origin", host.origin).header("Beardr-Host-Id", identity.hostId)
            .header("Content-Digest", digest)
        (if (file != null) AppSignature.OCTETS else payload?.type)?.let { builder.header("Content-Type", it) }
        // OkHttp 4.12 does not redact Authorization in Request.toString(); never log signed requests.
        token?.let { builder.header("Authorization", "Beardr $it") }
        val created = synchronized(lock) { correction?.let { it.seconds + (elapsed() - it.received) / 1000 } ?: wallSeconds() }
        val canonical = AppSignature.canonical(request.method, target, builder.build().headers, created, nonce, identity.keyId)
        val signature = keyOperation { AppSignature.derToRaw(identity.signer.sign(canonical.message)) }
        val guard = request.tag(SignedWrite::class.java) ?: SignedWrite()
        guard.arm()
        return builder.tag(SignedWrite::class.java, guard).header("Signature-Input", canonical.input)
            .header("Signature", "beardr=:${java.util.Base64.getEncoder().encodeToString(signature)}:").build()
    }

    private fun checkOrigin(request: Request) {
        val url = request.url
        check(url.isHttps && url.host == base.host && url.port == base.port &&
            url.username.isEmpty() && url.password.isEmpty() && url.fragment == null)
    }

    private fun verifiedTls(response: Response): Boolean = response.handshake != null && response.request.url.isHttps &&
        response.request.url.host == base.host && response.request.url.port == base.port

    private fun jsonRequest(path: String, body: JSONObject): Request {
        val bytes = body.toString().encodeUtf8()
        return Request.Builder().url(base.resolve(path)!!).post(SignedRequestBody(bytes, AppSignature.JSON))
            .tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON)).build()
    }

    private fun authJson(response: Response): JSONObject = try {
        val source = response.body?.source() ?: throw appUnsupported(response.code)
        if (source.request(4097)) throw appUnsupported(response.code)
        JSONObject(source.readUtf8())
    } catch (_: org.json.JSONException) {
        throw appUnsupported(response.code)
    }

    private fun serverTime(body: JSONObject): Long? = when (val value = body.opt("server_time")) {
        is Int -> value.toLong()
        is Long -> value
        else -> null
    }?.takeIf { it in 0..999_999_999_999_999L }

    private fun newIdentity(): Identity = keyOperation {
        repeat(3) {
            try {
                return@keyOperation loadIdentity(randomBytes(16).toHex(), create = true)
            } catch (_: DeviceKeyAliasExists) { /* Leave the existing alias untouched and draw another host ID. */ }
        }
        error("No unused device key alias")
    }

    private fun loadIdentity(hostId: String, create: Boolean): Identity {
        val key = signer(hostId, create)
        return try {
            val spki = key.publicKey()
            Identity(hostId, key, AppSignature.b64url(spki), AppSignature.keyId(spki))
        } catch (failure: Exception) {
            if (create) runCatching { key.delete() }
            throw failure
        }
    }

    private fun randomBytes(size: Int) = ByteArray(size).also(random::nextBytes)
    private fun keyFailure() = GatewayFailure("device_key_unavailable", "기기 서명 키를 사용할 수 없습니다. 기기 상태를 확인한 뒤 새 QR이나 코드로 페어링하세요.")
    private inline fun <T> keyOperation(action: () -> T): T = try { action() } catch (_: Exception) { throw keyFailure() }
    private inline fun <T> storage(afterPair: Boolean = false, action: () -> T): T = try { action() } catch (_: Exception) {
        val extra = if (afterPair) " 발급된 등록이 있다면 호스트의 기기 목록에서 해지하세요." else ""
        throw GatewayFailure("credential_store_failed", "기기 인증 정보를 열거나 저장하지 못했습니다. 새 QR이나 코드로 페어링하세요.$extra")
    }
    private fun pairingUnknown(status: Int? = null) = GatewayFailure("pairing_result_unknown",
        "페어링 결과를 확인하지 못했습니다. 호스트의 기기 목록에서 발급된 등록을 해지하고 새 QR이나 코드를 사용하세요.", status)

    private companion object { const val NONCE_MS = 60_000L }
}
