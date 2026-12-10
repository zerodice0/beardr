package io.github.zerodice0.beardr

import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.min

private val editorRule = Regex("[─━═]+")
private val editorAbove = Regex("─+ ↑ [0-9]+ more ─*")
private val editorBelow = Regex("─+ ↓ [0-9]+ more ─*")

/** Interior rows of the pi editor, using the same separator rules as the web client. */
internal fun piEditorRows(cursorRow: Int, cols: Int, rows: Int, lineAt: (Int) -> String?): IntRange? {
    if (cursorRow !in 0 until rows) return null
    val maxLines = maxOf(5, rows * 3 / 10)
    fun border(row: Int, overflow: Regex): Boolean = lineAt(row)?.let {
        it.length == cols && (editorRule.matches(it) || overflow.matches(it))
    } == true
    var top = cursorRow - 1
    var bottom = cursorRow + 1
    while (top >= 0 && cursorRow - top <= maxLines && !border(top, editorAbove)) top--
    while (bottom < rows && bottom - cursorRow <= maxLines && !border(bottom, editorBelow)) bottom++
    return if (top >= 0 && bottom < rows && bottom - top <= maxLines + 1) (top + 1) until bottom else null
}

// Match the web tap allowance without making the rest of the prompt row an editor.
internal fun terminalCursorHit(x: Float, y: Float, rect: IntArray?, density: Float,
    visibleAt: (Float, Float) -> Boolean): Boolean {
    if (rect == null || rect[2] <= 0 || rect[3] <= 0) return false
    val width = rect[2].toFloat()
    val height = rect[3].toFloat()
    val centerX = rect[0] + width / 2
    val centerY = rect[1] + height / 2
    return abs(x - centerX) <= width / 2 + min(8 * density, width / 2) &&
        abs(y - centerY) <= height / 2 + min(5 * density, height / 3) && visibleAt(centerX, centerY)
}

internal data class TerminalTapTarget(val link: TerminalLinkHit?, val keyboardHit: Boolean, val caretRow: Int? = null)

internal inline fun terminalTapTarget(col: Int, row: Int, pi: Boolean, cursorHit: Boolean, atBottom: Boolean,
    link: TerminalLinkHit?, snapshotText: () -> TerminalTextGrid?): TerminalTapTarget {
    if (link != null || !atBottom) return TerminalTapTarget(link, false)
    if (pi) {
        val grid = snapshotText()
        val editorHit = grid?.piEditorHit(col, row)
        if (grid != null && editorHit != null) {
            return TerminalTapTarget(null, editorHit, grid.caretRow)
        }
    }
    return TerminalTapTarget(null, cursorHit)
}

/** Converts view coordinates before reading the terminal, then checks caret visibility back on the UI thread. */
internal class TerminalTapTargets(private val lookup: (Int, Int, Boolean, Boolean, (TerminalTapTarget) -> Unit) -> Unit) {
    var paneAgent: String? = null

    fun readTapTarget(x: Float, y: Float, cellWidth: Int, cellHeight: Int, cursorHit: Boolean,
        caretVisible: (Float, Float) -> Boolean, result: (TerminalTapTarget) -> Unit) {
        lookup(floor(x / cellWidth).toInt(), floor(y / cellHeight).toInt(), paneAgent == "pi", cursorHit) { target ->
            val hit = target.keyboardHit && (target.caretRow?.let { caretVisible(x, (it + .5f) * cellHeight) } ?: true)
            result(target.copy(keyboardHit = hit))
        }
    }
}
