package dev.zerodice0.beardr.connection

import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.net.URI
import java.util.Base64

/** A credential belongs to exactly one HTTPS origin and (for LAN) one SPKI pin. */
@ConsistentCopyVisibility
data class HostIdentity private constructor(val origin: String, val fingerprint: String?) {
    val name: String get() = origin.toHttpUrlOrNull()!!.host

    companion object {
        fun parse(address: String, fingerprint: String? = null): HostIdentity? {
            val raw = uri(address.trim()) ?: return null
            if (!raw.scheme.equals("https", ignoreCase = true) || raw.host == null ||
                raw.rawUserInfo != null || raw.rawQuery != null || raw.rawFragment != null ||
                raw.rawPath !in listOf("", "/") || raw.rawAuthority.endsWith(':')) return null
            val url = raw.toASCIIString().toHttpUrlOrNull() ?: return null
            if (fingerprint != null && (!fingerprint.matches(Regex("[a-fA-F0-9]{64}")) ||
                    !isPrivateV4(raw.host) || raw.host != url.host)) return null
            return HostIdentity(url.toString().removeSuffix("/"), fingerprint?.lowercase())
        }
    }
}

// Never include the submitted secret in a generated toString().
class PairingInput(val host: HostIdentity, val secret: String)

object Pairing {
    fun manual(address: String, code: String): PairingInput? {
        val host = HostIdentity.parse(address) ?: return null
        return code.trim().takeIf { it.matches(Regex("[0-9]{6}")) }?.let { PairingInput(host, it) }
    }

    fun scan(text: String): PairingInput? {
        val raw = uri(text) ?: return null
        if (raw.scheme.equals("https", ignoreCase = true)) {
            val fragment = raw.rawFragment?.takeIf { it.startsWith("pair=") } ?: return null
            val secret = fragment.removePrefix("pair=").takeIf(::validSecret) ?: return null
            val host = HostIdentity.parse(text.substringBefore('#')) ?: return null
            return PairingInput(host, secret)
        }
        val params = query(raw, "pair", setOf("v", "u", "c", "fp")) ?: return null
        if (params["v"] != "1") return null
        val host = HostIdentity.parse(params.getValue("u"), params.getValue("fp")) ?: return null
        val secret = params.getValue("c").takeIf(::validSecret) ?: return null
        return PairingInput(host, secret)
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
