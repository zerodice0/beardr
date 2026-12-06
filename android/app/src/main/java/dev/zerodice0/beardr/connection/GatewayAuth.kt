package dev.zerodice0.beardr.connection

import dev.zerodice0.beardr.storage.CredentialStore
import okhttp3.Request
import okhttp3.Response

/** Credentials and the HTTP/upgrade request signing policy belong to the selected authentication adapter. */
interface GatewayAuth {
    fun restore()
    fun apply(request: Request.Builder)
    fun acceptPairing(response: Response)
}

class WebCookieAuth(private val host: HostIdentity, private val store: CredentialStore) : GatewayAuth {
    private companion object {
        const val COOKIE = "__Host-beardr_device"
        val TOKEN_FORMAT = Regex("[A-Za-z0-9_-]{32,256}")
    }

    private var value: String? = null

    override fun restore() {
        value = storeOperation { store.load(host) }?.takeIf(TOKEN_FORMAT::matches)
    }

    override fun apply(request: Request.Builder) {
        val url = request.build().url
        check(url.isHttps && url.newBuilder().encodedPath("/").query(null).fragment(null).build().toString().removeSuffix("/") == host.origin)
        check(host.fingerprint == null) // This compatibility adapter does not have a pinned TLS transport.
        request.header("Origin", host.origin)
        value?.let { request.header("Cookie", "$COOKIE=$it") }
    }

    override fun acceptPairing(response: Response) {
        val match = response.headers("Set-Cookie").map { it.substringBefore(';').split('=', limit = 2) }
            .singleOrNull { it.size == 2 && it[0] == COOKIE }?.get(1)?.takeIf(TOKEN_FORMAT::matches)
            ?: throw GatewayFailure("pairing_unavailable", "게이트웨이에서 기기 인증 정보를 발급하지 않았습니다.")
        storeOperation { store.save(host, match) }
        value = match
    }

    private fun <T> storeOperation(action: () -> T): T = try { action() } catch (_: Exception) {
        throw GatewayFailure("credential_store_failed", "기기 인증 정보를 열거나 저장하지 못했습니다. 새 코드로 페어링하세요.")
    }
}
