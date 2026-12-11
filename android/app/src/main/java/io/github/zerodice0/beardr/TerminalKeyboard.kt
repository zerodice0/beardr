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

// Match the web tap allowance for the cursor cell.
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

internal fun terminalShellKeyboardHit(x: Float, y: Float, positions: IntArray?, cellWidth: Int, cellHeight: Int,
    density: Float, visibleAt: (Float, Float) -> Boolean): Boolean {
    if (positions == null || !visibleAt(x, y)) return false
    val caretX = positions[4]
    val caretY = positions[5]
    // A hidden drawing cursor still has a logical caret in the live viewport.
    if (caretX >= 0 && caretY >= 0) {
        if (y >= caretY) return true
        if (positions[2] <= 0 || positions[3] <= 0) {
            return terminalCursorHit(x, y, intArrayOf(caretX, caretY, cellWidth, cellHeight), density, visibleAt)
        }
    }
    return terminalCursorHit(x, y, positions, density, visibleAt)
}

internal data class TerminalTapTarget(val link: TerminalLinkHit?, val keyboardHit: Boolean,
    val caretRow: Int? = null, val shellAreaAllowed: Boolean = false)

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
    return TerminalTapTarget(null, cursorHit, shellAreaAllowed = !pi)
}

/** Converts view coordinates before reading the terminal, then checks caret visibility back on the UI thread. */
internal class TerminalTapTargets(private val lookup: (Int, Int, Boolean, Boolean, (TerminalTapTarget) -> Unit) -> Unit) {
    var paneAgent: String? = null

    fun readTapTarget(x: Float, y: Float, cellWidth: Int, cellHeight: Int, positions: IntArray?, density: Float,
        mouseMode: () -> Boolean, visibleAt: (Float, Float) -> Boolean, result: (TerminalTapTarget) -> Unit) {
        val pi = paneAgent == "pi"
        // Extend from the caret row to the bottom only outside pi and while the client mouse mode is off.
        // herdr terminal attach uses an outer alternate screen and does not report the pane's screen mode.
        val allowShellArea = !pi && !mouseMode()
        fun cursorHit() = terminalCursorHit(x, y, positions, density, visibleAt)
        val shellHit = allowShellArea && terminalShellKeyboardHit(x, y, positions, cellWidth, cellHeight, density, visibleAt)
        lookup(floor(x / cellWidth).toInt(), floor(y / cellHeight).toInt(), pi, cursorHit()) { target ->
            val mouseModeEnabledDuringLookup = allowShellArea && mouseMode()
            val useShellArea = allowShellArea && target.shellAreaAllowed && !mouseModeEnabledDuringLookup
            val keyboardHit = if (useShellArea) shellHit else target.keyboardHit &&
                (!mouseModeEnabledDuringLookup || cursorHit())
            val hit = keyboardHit && (target.caretRow?.let { visibleAt(x, (it + .5f) * cellHeight) } ?: true)
            result(target.copy(keyboardHit = hit))
        }
    }
}
