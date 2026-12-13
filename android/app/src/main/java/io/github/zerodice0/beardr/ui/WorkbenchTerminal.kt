package io.github.zerodice0.beardr.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.github.zerodice0.beardr.TerminalInputView

internal class MouseMode {
    var enabled by mutableStateOf(false)
}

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
    val mouseMode: MouseMode? get() = null
    fun font(size: Int)
    fun retry() {}
    fun takeOver() {}
    fun supportsPiReply() = false
    fun scrollPiReply() {}
    fun scrollBottom() {}
    fun scrollTo(offset: Long) {}
}

internal interface WorkbenchKeys {
    val bars: Map<KeyProfile, List<KeyCap>>
    val corners: Map<KeyProfile, Map<DpadCorner, String?>>
    val font: Int
    val collapsed: Boolean
    val damaged: Boolean get() = false
    fun collapse(value: Boolean)
}
