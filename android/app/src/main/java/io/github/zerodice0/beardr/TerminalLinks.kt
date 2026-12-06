package io.github.zerodice0.beardr

import java.nio.ByteBuffer
import java.nio.ByteOrder
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

internal data class TerminalLink(val url: String, val key: String, val confirmationHost: String? = null)

internal object TerminalLinks {
    // JavaScript’s URL patterns use ASCII word and digit classes; Android’s regex engine does not.
    private val anyUrl = Regex("""(?:https?://|mailto:|ftp://|ssh://|git://|tel:|magnet:|gemini://|gopher://|news:)[A-Za-z0-9_.\-~:/?#@!$&*+,;=%]+""", RegexOption.IGNORE_CASE)
    private val tailUrl = Regex("""https?://[A-Za-z0-9_.~-]+(?::[0-9]+)?[/?#][A-Za-z0-9_.\-~:/?#@!$&*+,;=%]*$""", RegexOption.IGNORE_CASE)
    private val leadingFragment = Regex("""^[A-Za-z0-9_.\-~:/?#@!$&*+,;=%]+""")
    private val trailing = Regex("""[.,;!?)\]]+$""")
    private val listMarker = Regex("""^(?:[-+*]|[0-9]{1,9}[.)]) +(?:\[[ xX]\] +)?""")
    private val distinctScheme = Regex("""^[a-z][A-Za-z0-9_+.-]*:(?://|[^/]|$)""", RegexOption.IGNORE_CASE)
    private val standalonePath = Regex("""^(?:\.{1,2}|~)?/""")
    private val singlePathSegment = Regex("""^/[A-Za-z0-9_~]*[._-][A-Za-z0-9_~.-]+$""")
    private val inlineLabel = Regex("""^[\p{L}\p{N}_-]+[:：]$""")
    private val closers = mapOf('(' to ")", '[' to "]", '<' to ">", '"' to "\"")
    private val separator = Regex("""^([-=_*~.])\1+$""")
    private val pathEvidence = Regex("""(?:/[A-Za-z0-9_~%-]|[?&][A-Za-z0-9_%-]+=|#[A-Za-z0-9_%-]|%[0-9a-f]{2})""", RegexOption.IGNORE_CASE)
    private val queryValue = Regex("""[?&][A-Za-z0-9_%-]+=[^?#&]*$""")
    private val queryValueStart = Regex("""[?&][A-Za-z0-9_%-]+=$""")
    private val nestedHttp = Regex("""^https?://""", RegexOption.IGNORE_CASE)
    private val word = Regex("""[A-Za-z0-9_][A-Za-z0-9_.-]*""")
    private val number = Regex("""[0-9]+""")
    private val numericPathTail = Regex("""/[0-9]+$""")
    private val initialHangul = Regex("""^\p{sc=Hangul}""")
    private val spaceThenHangul = Regex("""^\s+\p{sc=Hangul}""")
    private const val maxLinkRows = 24

    internal data class Cell(val text: String, val fg: Int = 0, val bg: Int = 0, val flags: Int = 0) {
        val wide get() = flags and 1 != 0
        val explicit get() = flags and 2 != 0
        val underlined get() = flags and 16 != 0
        fun sameStyle(last: Cell) = !explicit && fg == last.fg && bg == last.bg && (flags and 28) == (last.flags and 28)
    }
    internal data class Row(val cells: List<Cell>, val wrapped: Boolean = false)
    private data class Line(val row: Row, val text: String, val end: Int)

    private const val maxLinkBytes = 65_536
    private val scheme = Regex("^[a-z][a-z0-9+.-]*:", RegexOption.IGNORE_CASE)
    private val hostWithPort = Regex("^[^/?#:@]+:[0-9]+(?:[/?#]|$)")
    private val httpScheme = Regex("^https?:", RegexOption.IGNORE_CASE)

    fun explicit(uri: String, label: String, key: String = "osc"): TerminalLink? {
        val target = uri.takeIf { it.length <= maxLinkBytes }?.toHttpUrlOrNull() ?: return null
        val text = label.trim()
        val bareHostWithPort = hostWithPort.containsMatchIn(text) && !httpScheme.containsMatchIn(text)
        val visible = if (text.isEmpty()) null else
            http(if (scheme.containsMatchIn(text) && !bareHostWithPort) text else "https://$text")
        val url = target.toString()
        // HttpUrl canonicalizes the scheme and host, including ASCII encoding of IDNs.
        val confirmationHost = target.host.takeUnless { visible?.removeSuffix("/") == url.removeSuffix("/") }
        return TerminalLink(url, key, confirmationHost)
    }

    private fun http(uri: String): String? = uri.takeIf { it.length <= maxLinkBytes }?.toHttpUrlOrNull()?.toString()

    fun decode(bytes: ByteArray?, col: Int): TerminalLink? {
        if (bytes == null || bytes.size < 11) return null
        val input = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).apply { position(1) }
        if (bytes[0].toInt() == 1) {
            val row = input.int
            val start = input.short.toInt()
            val uriSize = input.int
            if (row < 0 || start !in 0 until 500 || uriSize !in 1..minOf(maxLinkBytes, input.remaining()) ||
                input.remaining() - uriSize > maxLinkBytes) return null
            val uri = String(bytes, input.position(), uriSize, Charsets.UTF_8)
            input.position(input.position() + uriSize)
            val label = String(bytes, input.position(), input.remaining(), Charsets.UTF_8)
            return explicit(uri, label, "osc:$row:$start")
        }
        if (bytes[0].toInt() != 0) return null
        val first = input.int
        val cols = input.short.toInt()
        val count = input.short.toInt()
        val row = input.short.toInt()
        if (first < 0 || cols !in 1..500 || count !in 1..512 || row !in 0 until count || col !in 0 until cols ||
            input.remaining() < count * (1 + cols * 11)) return null
        val lines = List(count) {
            if (!input.hasRemaining()) return null
            val wrapped = input.get().toInt() != 0
            val cells = List(cols) {
                if (input.remaining() < 11) return null
                val fg = input.int
                val bg = input.int
                val flags = input.get().toInt()
                val len = input.short.toInt() and 0xffff
                if (len > input.remaining()) return null
                val text = String(bytes, input.position(), len, Charsets.UTF_8)
                input.position(input.position() + len)
                Cell(text, fg, bg, flags)
            }
            Row(cells, wrapped)
        }
        return if (input.hasRemaining()) null else hit(lines, first, row, col)
    }

    fun hit(rows: List<Row>, first: Int, row: Int, col: Int): TerminalLink? {
        val hit = rows.getOrNull(row)?.cells?.getOrNull(col) ?: return null
        if (hit.explicit) return null
        var start = row
        var end = row
        while (start > 0 && rows[start].wrapped) start--
        while (end + 1 < rows.size && rows[end + 1].wrapped) end++
        if (start == end) inferred(rows, first, row, col)?.let { return it }
        var offset = 0
        val logical = buildString {
            for (y in start..end) for ((x, cell) in rows[y].cells.withIndex()) {
                if (y == row && x == col) offset = length
                val cp = if (cell.text.isNotEmpty()) cell.text.codePointAt(0) else 0
                if (cp >= 32) appendCodePoint(cp) else append(' ')
            }
        }
        for (match in anyUrl.findAll(logical)) {
            val url = match.value.replace(trailing, "")
            if (url.length <= 8 || offset !in match.range.first until match.range.first + url.length) continue
            return http(url)?.let { TerminalLink(it, "url:${first + start}:${match.range.first}") }
        }
        return null
    }

    private fun inferred(rows: List<Row>, firstRow: Int, hitRow: Int, hitCol: Int): TerminalLink? {
        val cache = mutableMapOf<Int, Line?>()
        fun read(y: Int): Line? {
            if (y in cache) return cache[y]
            val row = rows[y]
            var end = 0
            val text = buildString {
                var x = 0
                while (x < row.cells.size) {
                    val cell = row.cells[x]
                    val chars = cell.text.ifEmpty { " " }
                    append(chars)
                    x += if (cell.wide) 2 else 1
                    if (chars.isNotBlank()) end = x
                }
            }.trimEnd()
            return text.takeIf { it.isNotEmpty() }?.let { Line(row, it, end) }.also { cache[y] = it }
        }
        // A redraw can erase a wrap flag. Only infer a join at the edge or the TUI's one-cell margin.
        var result: TerminalLink? = null
        for (y in hitRow downTo maxOf(0, hitRow - maxLinkRows + 1)) {
            val first = read(y) ?: break
            val margin = first.row.cells.size - first.end
            if (margin !in 0..1 || first.row.wrapped) {
                if (y == hitRow) continue
                break
            }
            val url = tailUrl.find(first.text) ?: continue
            val prefix = first.text.substring(0, url.range.first)
            val indent = prefix.length - prefix.trimStart().length
            val marker = listMarker.find(prefix.drop(indent))?.value.orEmpty()
            val opening = prefix.drop(indent + marker.length)
            val closing = closers[opening.lastOrNull()]
            val label = if (closing != null) opening.dropLast(1) else opening
            if (margin == 1 && (indent < margin || (label.isNotEmpty() && !inlineLabel.matches(label)))) continue
            val urlCol = first.end - url.value.length
            val last = first.row.cells.getOrNull(first.end - 1) ?: continue
            if (first.row.cells.getOrNull(urlCol)?.explicit != false || last.explicit) continue
            var link = url.value
            var hitOffset = if (y == hitRow && hitCol in urlCol until first.end) hitCol - urlCol else -1
            var added = false
            for (next in y + 1 until minOf(rows.size, y + maxLinkRows)) {
                val part = read(next) ?: break
                if (part.row.wrapped) break
                val content = part.text.trimStart()
                val leading = part.text.length - content.length
                val token = leadingFragment.find(content)?.value ?: break
                if (listMarker.containsMatchIn(content) || separator.matches(token)) break
                if (distinctScheme.containsMatchIn(token) && !(queryValueStart.containsMatchIn(link) && nestedHttp.containsMatchIn(token))) break
                val suffix = content.drop(token.length)
                val tokenEnd = leading + token.length
                val full = suffix.isEmpty() && tokenEnd == first.end
                val expected = indent + marker.length
                val codeContinuation = marker.isEmpty() && indent == margin + 2 && leading == margin
                val shellContinuation = margin == 0 && leading == 0
                if ((!shellContinuation && leading != expected && !codeContinuation) || tokenEnd > first.end ||
                    part.row.cells.getOrNull(leading)?.sameStyle(last) != true || part.row.cells.getOrNull(tokenEnd - 1)?.sameStyle(last) != true) break
                if (!full && !last.underlined && suffix.isEmpty() && standalonePath.containsMatchIn(token) &&
                    !singlePathSegment.matches(token.replace(trailing, ""))) break
                val inlineEnd = (closing != null && suffix.startsWith(closing)) ||
                    (word.matches(token) && initialHangul.containsMatchIn(suffix)) ||
                    (numericPathTail.containsMatchIn(link) && number.matches(token) && spaceThenHangul.containsMatchIn(suffix))
                if (!full && !last.underlined && !pathEvidence.containsMatchIn(token) && !inlineEnd &&
                    !(suffix.isEmpty() && (added || queryValue.containsMatchIn(link)))) break
                if (next == hitRow && hitCol in leading until tokenEnd) hitOffset = link.length + hitCol - leading
                link += token
                added = true
                if (!full) break
            }
            val trimmed = link.replace(trailing, "")
            if (added && hitOffset in trimmed.indices) http(trimmed)?.let { result = TerminalLink(it, "url:${firstRow + y}:$urlCol") }
        }
        return result
    }
}
