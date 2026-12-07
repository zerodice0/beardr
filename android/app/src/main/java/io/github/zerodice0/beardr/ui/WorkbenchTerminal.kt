package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.TerminalInputView

internal data class TerminalStatus(val code: String, val guidance: String, val retry: Boolean)

/** What the workbench needs to display a terminal; no host or credential access. */
internal interface WorkbenchTerminal {
    val input: TerminalInputView
    val status: TerminalStatus
    val inputReady: Boolean
    val grid: Pair<Int, Int>
    val gridFont: Int?
    val pinchFont: Int?
    val scrolledBack: Boolean get() = false
    fun font(size: Int)
    fun retry() {}
    fun takeOver() {}
    fun scrollBottom() {}
}

internal interface WorkbenchKeys {
    val bars: Map<KeyProfile, List<KeyCap>>
    val corners: Map<KeyProfile, Map<DpadCorner, String?>>
    val font: Int
    val collapsed: Boolean
    val damaged: Boolean get() = false
    fun collapse(value: Boolean)
}
