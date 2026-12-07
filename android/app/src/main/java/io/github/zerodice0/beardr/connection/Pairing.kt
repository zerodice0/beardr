package io.github.zerodice0.beardr.connection

import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import org.json.JSONObject
import java.net.URI
import java.util.Base64

/** A credential belongs to exactly one HTTPS origin and (for LAN) one SPKI pin. */
@ConsistentCopyVisibility
data class HostIdentity private constructor(val origin: String, val fingerprint: String?) {
    val name: String get() = origin.toHttpUrlOrNull()!!.host

    fun lanAddress(address: String): HostIdentity? = fingerprint?.let { parse(address.trim().removeSuffix("/"), it) }

    companion object {
        internal fun isCanonicalOrigin(origin: String): Boolean =
            originUri(origin)?.toASCIIString()?.toHttpUrlOrNull()?.toString()?.removeSuffix("/") == origin

        internal fun needsLanFingerprint(address: String): Boolean =
            originUri(address.trim())?.host?.let(::isPrivateV4) == true

        private fun originUri(address: String): URI? = uri(address)?.takeIf { raw ->
            raw.scheme.equals("https", ignoreCase = true) && raw.host != null &&
                raw.rawUserInfo == null && raw.rawQuery == null && raw.rawFragment == null &&
                raw.rawPath in listOf("", "/") && !raw.rawAuthority.endsWith(':')
        }

        fun parse(address: String, fingerprint: String? = null): HostIdentity? {
            val raw = originUri(address.trim()) ?: return null
            val url = raw.toASCIIString().toHttpUrlOrNull() ?: return null
            if (fingerprint == null && isPrivateV4(url.host)) return null
            if (fingerprint != null && (!fingerprint.matches(Regex("[a-f0-9]{64}")) ||
                    raw.rawPath != "" || !isPrivateV4(raw.host) || raw.host != url.host)) return null
            return HostIdentity(url.toString().removeSuffix("/"), fingerprint)
        }
    }
}

private const val MIN_LAN_API = 29
internal const val LAN_ANDROID_VERSION_GUIDANCE = "LAN 연결은 Android 10 이상에서 쓸 수 있습니다. Tailscale이나 사용자 도메인 경로를 쓰세요"
internal fun supportsLan(sdk: Int) = sdk >= MIN_LAN_API

enum class PairingKind { CODE, WEB_QR, LAN_QR }
// Never include the submitted secret in a generated toString().
class PairingInput(val host: HostIdentity, val secret: String, val kind: PairingKind, val external: Boolean)
sealed interface QrResult {
    class Accepted(val input: PairingInput) : QrResult
    data object Legacy : QrResult
    data object Invalid : QrResult
}

object Pairing {
    fun manual(address: String, code: String, external: Boolean = false, fingerprint: String? = null): PairingInput? {
        val host = HostIdentity.parse(address.trim().removeSuffix("/"), fingerprint?.trim()) ?: return null
        return code.trim().takeIf { it.matches(Regex("[0-9]{6}")) }?.let { PairingInput(host, it, PairingKind.CODE, external) }
    }

    fun scan(text: String): PairingInput? = (classifyQr(text) as? QrResult.Accepted)?.input

    /** Scanner input only. Exported intents must use addLink, not this parser. */
    fun classifyQr(text: String): QrResult {
        if (text.startsWith(LAN_PREFIX)) return lanQr(text.removePrefix(LAN_PREFIX))
        val raw = uri(text) ?: return QrResult.Invalid
        if (raw.scheme.equals("https", ignoreCase = true)) {
            val fragment = raw.rawFragment?.takeIf { it.startsWith("pair=") } ?: return QrResult.Invalid
            val host = HostIdentity.parse(text.substringBefore('#')) ?: return QrResult.Invalid
            val secret = fragment.removePrefix("pair=")
            if (secret.matches(Regex("[0-9]{6}"))) return QrResult.Legacy
            if (!validSecret(secret)) return QrResult.Invalid
            return QrResult.Accepted(PairingInput(host, secret, PairingKind.WEB_QR, external = true))
        }
        return QrResult.Invalid
    }

    private const val LAN_PREFIX = "BEARDR-LAN1 "
    private val lanPayload = Regex("[A-Za-z0-9_-]{1,4096}")
    private val lanSecret = Regex("[A-Za-z0-9_-]{32}")
    private val jsonString = Regex("\"(?:[^\"\\\\\\x00-\\x1f]|\\\\(?:[\"\\\\/bfnrt]|u[0-9a-fA-F]{4}))*\"")

    private fun lanQr(payload: String): QrResult {
        if (!lanPayload.matches(payload)) return QrResult.Invalid
        val fields = runCatching {
            val decoded = Base64.getUrlDecoder().decode(payload)
            if (Base64.getUrlEncoder().withoutPadding().encodeToString(decoded) != payload) return QrResult.Invalid
            lanFields(decoded.decodeToString(throwOnInvalidSequence = true))
        }.getOrNull() ?: return QrResult.Invalid
        val origin = fields.getValue("u")
        if (origin.any { it.isWhitespace() }) return QrResult.Invalid
        val host = HostIdentity.parse(origin, fields.getValue("fp")) ?: return QrResult.Invalid
        val secret = fields.getValue("c").takeIf(lanSecret::matches) ?: return QrResult.Invalid
        return QrResult.Accepted(PairingInput(host, secret, PairingKind.LAN_QR, external = false))
    }

    // Android JSONObject accepts duplicate members and non-JSON syntax. Tokenize this small schema first.
    private fun lanFields(json: String): Map<String, String>? {
        var pos = 0
        fun whitespace() { while (pos < json.length && json[pos] in " \t\r\n") pos++ }
        fun consume(expected: Char): Boolean {
            whitespace()
            if (json.getOrNull(pos) != expected) return false
            pos++
            return true
        }
        fun string(): String? {
            whitespace()
            val match = jsonString.matchAt(json, pos) ?: return null
            pos += match.value.length
            return JSONObject("{\"s\":${match.value}}").getString("s")
        }
        val fields = mutableMapOf<String, String>()
        if (!consume('{')) return null
        repeat(3) { index ->
            if (index > 0 && !consume(',')) return null
            val key = string() ?: return null
            if (key !in setOf("u", "c", "fp") || key in fields || !consume(':')) return null
            fields[key] = string() ?: return null
        }
        if (!consume('}')) return null
        whitespace()
        return fields.takeIf { pos == json.length }
    }

    /** Exported activity accepts an address, never either QR format or a secret. */
    fun addLink(text: String): HostIdentity? = uri(text)?.let { raw ->
        query(raw, "add", setOf("u"))?.get("u")?.let(HostIdentity::parse)
    }

    private fun validSecret(secret: String): Boolean {
        if (!secret.matches(Regex("[A-Za-z0-9_-]{22,342}"))) return false
        val bytes = runCatching { Base64.getUrlDecoder().decode(secret) }.getOrNull() ?: return false
        return bytes.size >= 16 && Base64.getUrlEncoder().withoutPadding().encodeToString(bytes) == secret
    }

    private fun query(raw: URI, action: String, keys: Set<String>): Map<String, String>? {
        if (raw.scheme != "beardr" || raw.rawAuthority != action || raw.rawPath != "" || raw.rawFragment != null) return null
        val entries = raw.rawQuery?.split('&')?.map { it.split('=', limit = 2) } ?: return null
        if (entries.size != keys.size || entries.any { it.size != 2 } || entries.map { it[0] }.toSet() != keys) return null
        return runCatching { entries.associate { (key, value) ->
            key to java.net.URLDecoder.decode(value, Charsets.UTF_8.name())
        } }.getOrNull()
    }
}

private fun uri(text: String): URI? = text.takeIf { it.length in 1..4096 }?.let {
    runCatching { URI(it) }.getOrNull()
}

private fun isPrivateV4(host: String): Boolean {
    val parts = host.split('.')
    if (parts.size != 4 || parts.any { !it.matches(Regex("0|[1-9][0-9]{0,2}")) }) return false
    val octets = parts.map(String::toInt)
    if (octets.any { it !in 0..255 }) return false
    return octets[0] == 10 || (octets[0] == 172 && octets[1] in 16..31) ||
        (octets[0] == 192 && octets[1] == 168)
}
