package io.github.zerodice0.beardr

internal enum class TerminalTouchRelease { IGNORE, FINISH_SELECTION, RESOLVE_TAP }

internal fun terminalTouchRelease(isTap: Boolean, dismissedDpad: Boolean, selecting: Boolean,
    hasTapCandidate: Boolean): TerminalTouchRelease = when {
    dismissedDpad -> TerminalTouchRelease.IGNORE
    selecting -> TerminalTouchRelease.FINISH_SELECTION
    isTap && hasTapCandidate -> TerminalTouchRelease.RESOLVE_TAP
    else -> TerminalTouchRelease.IGNORE
}

internal data class TerminalMouseTarget(val cols: Int, val rows: Int, val cellWidth: Int, val cellHeight: Int,
    val inputReady: Boolean, val scrollRevisionAtBottom: Long?) {
    fun tapClick(x: Float, y: Float): String? {
        if (!inputReady || scrollRevisionAtBottom == null || cols <= 0 || rows <= 0 || cellWidth <= 0 || cellHeight <= 0) return null
        val col = (x / cellWidth).toInt().coerceIn(0, cols - 1) + 1
        val row = (y / cellHeight).toInt().coerceIn(0, rows - 1) + 1
        return "\u001b[<0;$col;${row}M\u001b[<0;$col;${row}m"
    }
}

internal fun resolveTerminalTap(x: Float, y: Float, mouseTarget: () -> TerminalMouseTarget?,
    readTarget: ((TerminalTapTarget) -> Unit) -> Unit, takeCandidate: () -> TerminalTapTarget?,
    openLink: (TerminalLink) -> Unit, externalInput: (() -> Unit) -> Unit,
    sendClick: (String) -> Unit, openKeyboard: () -> Unit) {
    val before = mouseTarget()
    readTarget { last ->
        val first = takeCandidate() ?: return@readTarget
        val link = last.link
        if (first.link != null || link != null) {
            if (link is TerminalLinkHit.Open && link == first.link) openLink(link.link)
            return@readTarget
        }
        // Link resolution is asynchronous. A wheel, grid or input-state change can invalidate the click.
        if (before != null && before == mouseTarget()) {
            before.tapClick(x, y)?.let { click -> externalInput { sendClick(click) } }
        }
        if (first.keyboardHit && last.keyboardHit) openKeyboard()
    }
}
