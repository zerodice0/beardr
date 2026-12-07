package io.github.zerodice0.beardr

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
