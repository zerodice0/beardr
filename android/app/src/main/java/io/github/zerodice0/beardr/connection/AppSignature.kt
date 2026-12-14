package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.storage.toHex
import java.security.MessageDigest
import java.util.Base64
import okhttp3.Headers
import okio.ByteString

internal object AppSignature {
    const val CHALLENGE = "/api/app/v1/challenge"
    const val PAIR = "/api/app/v1/pair"
    const val DEVICE = "/api/app/v1/device"
    const val PUSH = "/api/app/v1/push-registration"
    const val OVERVIEW = "/api/app/v1/overview"
    const val IMAGE = "/api/pane/image"
    const val LOCAL_PAGE = "/api/local-page"
    const val HERDR_COMMAND = "/api/herdr/command"
    const val CATALOG = "/api/catalog"
    const val HERDR_KEYS = "/api/herdr/keys"
    const val PANE_PREVIEW = "/api/pane/preview"
    const val CLOSE = "/api/close"
    const val CLOSE_PREVIEW = "/api/close/preview"
    const val SEARCH = "/api/pane/search"
    const val APPROVAL = "/api/approval"
    const val APPROVAL_PREVIEW = "/api/approval/preview"
    const val IMAGE_TOKEN = "x-beardr-image-token"
    const val NEXT_NONCE = "beardr-next-nonce"
    const val JSON = "application/json"
    const val OCTETS = "application/octet-stream"
    private val percent = Regex("%(?![0-9a-fA-F]{2})")
    private val hex = Regex("[0-9a-f]+")
    private val urlChars = Regex("[A-Za-z0-9_-]+")
    private val p256Order = "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551"
        .chunked(2).map { it.toInt(16) }.toIntArray()
    private val spkiPrefix = "3059301306072a8648ce3d020106082a8648ce3d03010703420004"
        .chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    fun hex(value: String, size: Int) = value.length == size && hex.matches(value)
    fun b64url(bytes: ByteArray): String = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
    fun nonce(value: String, size: Int): Boolean = urlChars.matches(value) &&
        value.length == (size * 8 + 5) / 6 && b64url(Base64.getUrlDecoder().decode(value)) == value
    fun keyId(spki: ByteArray): String {
        require(spki.size == 91 && spki.copyOfRange(0, spkiPrefix.size).contentEquals(spkiPrefix))
        return MessageDigest.getInstance("SHA-256").digest(spki).toHex()
    }
    fun digest(body: ByteString) = digestHeader(body.sha256())
    fun digestHeader(sha256: ByteString) = "sha-256=:${sha256.base64()}:"

    data class Route(val path: String, val query: String?, val tag: String, val type: String?)

    fun route(method: String, target: String): Route {
        require(target.length <= 4096 && target.all { it.code in 0x21..0x7e && it != '#' })
        val path = target.substringBefore('?')
        val query = target.drop(path.length).takeIf { it.isNotEmpty() }?.drop(1)
        val required = when {
            path == "/api/keybindings" || path == HERDR_KEYS -> setOf("hostId")
            path == IMAGE -> setOf("hostId", "terminalId")
            path == PANE_PREVIEW -> setOf("hostId", "paneId", "terminalId")
            else -> emptySet()
        }
        val allowed = when (path) {
            "/api/keybindings" -> required + "path"
            IMAGE -> required + "kind"
            else -> required
        }
        val seen = mutableSetOf<String>()
        query?.split('&')?.forEach { field ->
            val pair = field.split('=', limit = 2)
            require(pair.size == 2 && pair[0] in allowed && seen.add(pair[0]) && !percent.containsMatchIn(pair[1]))
            require(pair[0] != "kind" || pair[1] == "video")
        }
        require(seen.containsAll(required))
        val (tag, type) = when (method to path) {
            "POST" to CHALLENGE -> "challenge" to JSON
            "POST" to PAIR -> "pair" to JSON
            "PUT" to PUSH -> "http" to JSON
            "GET" to PUSH, "DELETE" to PUSH -> "http" to null
            "POST" to IMAGE -> "http" to OCTETS
            "POST" to LOCAL_PAGE, "POST" to HERDR_COMMAND, "POST" to CLOSE, "POST" to CLOSE_PREVIEW, "POST" to SEARCH,
                "POST" to APPROVAL, "POST" to APPROVAL_PREVIEW -> "http" to JSON
            "GET" to "/api/ws", "GET" to "/api/graphics" -> "ws" to null
            "GET" to "/api/session", "GET" to "/api/build", "GET" to "/api/panes", "GET" to "/api/hosts",
            "GET" to OVERVIEW, "GET" to CATALOG, "GET" to HERDR_KEYS, "GET" to PANE_PREVIEW, "GET" to "/api/keybindings", "DELETE" to DEVICE -> "http" to null
            else -> throw IllegalArgumentException("Unsupported signature target")
        }
        return Route(path, query, "beardr-app-$tag-v1", type)
    }

    class Canonical(val params: String, val message: ByteArray) {
        val input get() = "beardr=$params"
    }

    fun canonical(method: String, target: String, headers: Headers, created: Long, nonce: String, keyId: String): Canonical {
        val route = route(method, target)
        require(headers.names().none {
            val name = it.lowercase()
            name in setOf("cookie", "origin", "content-encoding", "expect", "trailer") ||
                (name.startsWith("beardr-") && name !in setOf("beardr-origin", "beardr-host-id"))
        })
        fun field(name: String): String? {
            val values = headers.values(name)
            require(values.size <= 1)
            return values.singleOrNull()
        }
        val origin = requireNotNull(field("beardr-origin"))
        require(origin.length <= 300 && HostIdentity.isCanonicalOrigin(origin))
        val hostId = requireNotNull(field("beardr-host-id"))
        require(hex(hostId, 32) && hex(keyId, 64) && created in 0..999_999_999_999_999L)
        require(nonce(nonce, if (route.path == CHALLENGE) 16 else 24))
        val components = linkedMapOf(
            "@method" to method, "@path" to route.path, "@query" to "?${route.query.orEmpty()}",
            "beardr-origin" to origin, "beardr-host-id" to hostId,
            "content-digest" to requireNotNull(field("content-digest")),
        )
        val auth = field("authorization")
        require(when (route.path) { PAIR -> auth == null; CHALLENGE -> true; else -> auth != null })
        auth?.let { require(it.startsWith("Beardr ") && hex(it.removePrefix("Beardr "), 64)); components["authorization"] = it }
        require(field("content-type") == route.type)
        route.type?.let { components["content-type"] = it }
        val imageToken = field(IMAGE_TOKEN)
        require(if (route.path == IMAGE) imageToken != null && hex(imageToken, 32) else imageToken == null)
        imageToken?.let { components[IMAGE_TOKEN] = it }
        val params = components.keys.joinToString(" ", "(", ")") { "\"$it\"" } +
            ";created=$created;nonce=\"$nonce\";keyid=\"$keyId\";alg=\"ecdsa-p256-sha256\";tag=\"${route.tag}\""
        val message = buildString {
            components.forEach { (name, value) -> append("\"$name\": $value\n") }
            append("\"@signature-params\": $params")
        }
        return Canonical(params, message.encodeToByteArray())
    }

    fun derToRaw(der: ByteArray): ByteArray {
        require(der.size in 8..72 && der[0] == 0x30.toByte() && der[1].toInt() == der.size - 2)
        var offset = 2
        return ByteArray(64).also { raw ->
            for (index in 0..1) {
                require(offset + 2 <= der.size && der[offset++] == 0x02.toByte())
                val length = der[offset++].toInt()
                require(length in 1..33 && offset + length <= der.size && der[offset] >= 0)
                val pad = if (der[offset] == 0.toByte()) 1 else 0
                if (pad == 1) require(length >= 2 && der[offset + 1] < 0)
                val count = length - pad
                require(count <= 32)
                val start = index * 32
                der.copyInto(raw, start + 32 - count, offset + pad, offset + length)
                validateScalar(raw, start)
                offset += length
            }
            require(offset == der.size)
        }
    }

    fun rawToDer(raw: ByteArray): ByteArray {
        require(raw.size == 64)
        val integers = (0..1).map { index ->
            val start = index * 32
            validateScalar(raw, start)
            val first = (start until start + 32).first { raw[it] != 0.toByte() }
            val bytes = raw.copyOfRange(first, start + 32)
            val value = if (bytes[0] < 0) byteArrayOf(0) + bytes else bytes
            byteArrayOf(2, value.size.toByte()) + value
        }
        return byteArrayOf(0x30, (integers[0].size + integers[1].size).toByte()) + integers[0] + integers[1]
    }

    private fun validateScalar(raw: ByteArray, start: Int) {
        require((0..31).any { raw[start + it] != 0.toByte() })
        val diff = (0..31).firstOrNull { (raw[start + it].toInt() and 255) != p256Order[it] }
        require(diff != null && (raw[start + diff].toInt() and 255) < p256Order[diff])
    }
}
