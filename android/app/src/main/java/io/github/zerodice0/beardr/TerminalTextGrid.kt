package io.github.zerodice0.beardr

import java.nio.ByteBuffer
import java.nio.ByteOrder

internal data class TerminalTextCell(val text: String, val span: Int = 1)
internal data class TerminalTextRow(val cells: List<TerminalTextCell>, val wrapped: Boolean = false)

internal data class TerminalTextGrid(val cols: Int, val rows: List<TerminalTextRow>,
    val caretCol: Int = -1, val caretRow: Int = -1) {
    fun piEditorHit(col: Int, row: Int): Boolean? {
        if (caretCol !in 0 until cols) return null
        val editor = piEditorRows(caretRow, cols, rows.size) { y ->
            buildString(cols) {
                for (cell in rows[y].cells) {
                    if (cell.text.isEmpty()) append(' ') else appendCodePoint(cell.text.codePointAt(0))
                }
            }
        } ?: return null
        return col in 0 until cols && row in editor
    }

    fun cell(col: Int, row: Int): IntRange {
        val at = row.coerceIn(rows.indices)
        val x = col.coerceIn(0, cols - 1)
        val line = rows[at].cells
        val first = if (x > 0 && line[x - 1].span == 2) x - 1 else x
        val base = at * cols
        return (base + first)..(base + (first + line[first].span - 1).coerceAtMost(cols - 1))
    }

    fun word(col: Int, row: Int): IntRange? {
        if (col !in 0 until cols || row !in rows.indices) return null
        val at = row * cols
        val line = rows[row].cells
        fun printed(index: Int): Boolean = line[index - at].text.firstOrNull()?.let { !it.isWhitespace() && it != '\uFEFF' } == true
        var (first, last) = cell(col, row).let { it.first to it.last }
        if (!printed(first)) return null
        while (first > at) {
            val adjacent = cell(first - at - 1, row)
            if (!printed(adjacent.first)) break
            first = adjacent.first
        }
        while (last < at + cols - 1 && printed(last + 1)) last = cell(last - at + 1, row).last
        return first..last
    }

    fun selectedText(range: IntRange): String = buildString {
        val firstRow = range.first / cols
        val lastRow = range.last / cols
        for (y in firstRow..lastRow) {
            var x = if (y == firstRow) range.first % cols else 0
            val end = if (y == lastRow) range.last % cols else cols - 1
            val line = rows[y]
            if (y != firstRow && !line.wrapped) append('\n')
            val content = StringBuilder()
            var lastPrinted = 0
            while (x <= end) {
                val cell = line.cells[x]
                if (cell.text.isEmpty()) content.append(' ')
                else { content.append(cell.text); lastPrinted = content.length }
                x += cell.span
            }
            if (y < lastRow && rows[y + 1].wrapped) append(content, 0, lastPrinted)
            else append(content.trimEnd())
        }
    }

    fun matches(other: TerminalTextGrid?, range: IntRange): Boolean = other != null && cols == other.cols &&
        rows.size == other.rows.size && (range.first / cols..range.last / cols).all { rows[it] == other.rows[it] }

    companion object {
        fun parse(bytes: ByteArray?): TerminalTextGrid? {
            if (bytes == null || bytes.size < 8) return null
            val source = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            val cols = source.short.toInt()
            val rows = source.short.toInt()
            val caretCol = source.short.toInt()
            val caretRow = source.short.toInt()
            if (cols !in 1..500 || rows !in 1..300 || source.remaining() < rows * (1 + cols * 3)) return null
            val lines = List(rows) {
                if (!source.hasRemaining()) return null
                val wrapped = source.get().toInt() != 0
                val cells = List(cols) {
                    if (source.remaining() < 3) return null
                    val span = source.get().toInt()
                    val size = source.short.toInt() and 0xffff
                    if (span !in 1..2 || size > source.remaining()) return null
                    TerminalTextCell(String(bytes, source.position(), size, Charsets.UTF_8), span).also {
                        source.position(source.position() + size)
                    }
                }
                TerminalTextRow(cells, wrapped)
            }
            return if (source.hasRemaining()) null else TerminalTextGrid(cols, lines, caretCol, caretRow)
        }
    }
}
