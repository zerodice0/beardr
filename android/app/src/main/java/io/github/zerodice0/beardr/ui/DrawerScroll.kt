package io.github.zerodice0.beardr.ui

/** Moves the fewest pixels needed to show the row, measured relative to the current viewport. */
internal fun paneRevealOffset(current: Int, max: Int, viewport: Int, rowTop: Int, rowHeight: Int): Int {
    val rowBottom = rowTop + rowHeight
    val delta = when {
        rowTop < 0 || rowHeight > viewport -> rowTop
        rowBottom > viewport -> rowBottom - viewport
        else -> 0
    }
    return (current + delta).coerceIn(0, max)
}
