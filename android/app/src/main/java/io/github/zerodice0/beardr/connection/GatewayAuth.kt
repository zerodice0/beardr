package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.storage.CredentialStore
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import io.github.zerodice0.beardr.diagnostics.Stage
import okhttp3.Request
import okhttp3.Response

/** Credentials and the HTTP/upgrade request signing policy belong to the selected authentication adapter. */
interface GatewayAuth {
    suspend fun restore()
    suspend fun authorize(request: Request.Builder): Request
    suspend fun pair(input: PairingInput, send: suspend (Request) -> Response)
}

class WebCookieAuth(private val host: HostIdentity, private val store: CredentialStore) : GatewayAuth {
    private companion object {
        const val COOKIE = "__Host-beardr_device"
        val TOKEN_FORMAT = Regex("[A-Za-z0-9_-]{32,256}")
    }

    private var value: String? = null

    override suspend fun restore() {
        value = storeOperation { store.load(host) }?.takeIf(TOKEN_FORMAT::matches)
    }

    override suspend fun authorize(request: Request.Builder): Request = scoped(request, includeCookie = true)

    private fun scoped(request: Request.Builder, includeCookie: Boolean): Request {
        val url = request.build().url
        check(url.isHttps && url.newBuilder().encodedPath("/").query(null).fragment(null).build().toString().removeSuffix("/") == host.origin)
        check(host.fingerprint == null) // This compatibility adapter does not have a pinned TLS transport.
        request.header("Origin", host.origin)
        if (includeCookie) value?.let { request.header("Cookie", "$COOKIE=$it") }
        return request.build()
    }

    override suspend fun pair(input: PairingInput, send: suspend (Request) -> Response) {
        check(input.host == host)
        val field = when (input.kind) {
            PairingKind.CODE -> "code"
            PairingKind.WEB_QR -> "secret"
            PairingKind.LAN_QR -> error("LAN transport is not enabled")
        }
        val body = JSONObject(mapOf(field to input.secret, "label" to "beardr Android"))
        val request = Request.Builder().url(host.origin.toHttpUrl().resolve("/api/devices/pair")!!)
            .post(body.toString().toRequestBody("application/json".toMediaType()))
        send(scoped(request, includeCookie = false)).use {
            expectResponse(it, Stage.AUTH)
            acceptPairing(it)
        }
    }

    private fun acceptPairing(response: Response) {
        val match = response.headers("Set-Cookie").map { it.substringBefore(';').split('=', limit = 2) }
            .singleOrNull { it.size == 2 && it[0] == COOKIE }?.get(1)?.takeIf(TOKEN_FORMAT::matches)
            ?: throw GatewayFailure("pairing_cookie_missing", "게이트웨이에서 기기 인증 정보를 발급하지 않았습니다.", response.code)
        storeOperation { store.save(host, match) }
        value = match
    }

    private fun <T> storeOperation(action: () -> T): T = try { action() } catch (_: Exception) {
        throw GatewayFailure("credential_store_failed", "기기 인증 정보를 열거나 저장하지 못했습니다. 새 코드로 페어링하세요.")
    }
}
