package io.github.zerodice0.beardr.ui

/** Puts the row at the top of the viewport, measured relative to the current viewport, within the scroll range. */
internal fun paneRevealOffset(current: Int, max: Int, rowTop: Int): Int = (current + rowTop).coerceIn(0, max)
