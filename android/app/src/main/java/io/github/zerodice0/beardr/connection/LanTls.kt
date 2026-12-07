package io.github.zerodice0.beardr.connection

import okhttp3.ConnectionPool
import okhttp3.ConnectionSpec
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.TlsVersion
import java.io.IOException
import java.net.Proxy
import java.net.UnknownServiceException
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLException
import javax.net.ssl.X509TrustManager

private class LanPinMismatch : CertificateException()

private class LanTrust(private val pin: ByteArray) : X509TrustManager {
    override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        val key = chain?.firstOrNull()?.publicKey?.encoded ?: throw LanPinMismatch()
        if (!MessageDigest.isEqual(pin, MessageDigest.getInstance("SHA-256").digest(key))) throw LanPinMismatch()
    }

    override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        throw CertificateException()
    }

    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
}

internal fun OkHttpClient.Builder.lanTls(host: HostIdentity): OkHttpClient.Builder = apply {
    val pin = requireNotNull(host.fingerprint).chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    val trust = LanTrust(pin)
    val context = SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }
    sslSocketFactory(context.socketFactory, trust)
    connectionSpecs(listOf(ConnectionSpec.Builder(ConnectionSpec.MODERN_TLS).tlsVersions(TlsVersion.TLS_1_3).build()))
    // Trust the exact leaf key instead of CA names; the same key can serve a new LAN address.
    hostnameVerifier { name, session -> name == host.name && session.protocol == "TLSv1.3" }
    proxy(Proxy.NO_PROXY)
    protocols(listOf(Protocol.HTTP_1_1))
    connectionPool(ConnectionPool())
}

internal fun lanTransportFailure(error: Throwable): GatewayFailure? {
    if (generateSequence(error) { it.cause?.takeUnless { cause -> cause === it } }.any { it is LanPinMismatch }) {
        return GatewayFailure("tls_pin_mismatch", "저장한 지문과 호스트의 TLS 공개키가 일치하지 않습니다. PC의 herdr에서 beardr: Phone setup에 표시된 주소와 지문을 확인하세요. 호스트 키가 바뀌었다면 새 QR로 페어링하세요.")
    }
    if (error is SSLException || error is UnknownServiceException) return GatewayFailure("lan_tls_failed",
        "LAN TLS 1.3 연결을 확인하지 못했습니다. 호스트의 LAN 상태와 기기의 Android 버전을 확인하세요.")
    if (error is IOException && error !is GatewayFailure) return GatewayFailure("lan_connection_failed",
        "기기와 호스트가 같은 LAN에 있는지 확인하세요. 게이트웨이를 다시 시작하면 같은 네트워크에서는 LAN이 자동으로 다시 켜집니다. 호스트에서 LAN 상태를 확인하고, 꺼져 있으면 필요할 때 다시 켜세요.")
    return null
}
