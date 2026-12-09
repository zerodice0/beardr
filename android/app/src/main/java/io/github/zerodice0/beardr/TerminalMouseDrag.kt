package io.github.zerodice0.beardr

internal data class TerminalMouseCell(val col: Int, val row: Int) {
    fun press() = "\u001b[<0;$col;${row}M"
    fun drag() = "\u001b[<32;$col;${row}M"
    fun release() = "\u001b[<0;$col;${row}m"
}

internal class TerminalMouseDrag(private val externalInput: (() -> Unit) -> Unit, private val send: (String) -> Unit) {
    private data class Press(val target: TerminalMouseTarget, var last: TerminalMouseCell)
    private var press: Press? = null
    // A cancelled mouse drag still owns its stroke; its remaining motion must not turn into wheel input.
    var ownsStroke = false
        private set

    fun beginStroke() {
        cancel()
        ownsStroke = false
    }

    fun start(enabled: Boolean, x: Float, y: Float, mouseTarget: () -> TerminalMouseTarget?) {
        if (!enabled || ownsStroke) return
        val target = mouseTarget() ?: return
        val cell = target.cellAt(x, y) ?: return
        ownsStroke = true
        press = Press(target, cell)
        externalInput { send(cell.press()) }
    }

    fun move(target: TerminalMouseTarget?, x: Float, y: Float) {
        val down = press ?: return
        if (target != down.target) { cancel(); return }
        val cell = target.cellAt(x, y) ?: return
        if (cell == down.last) return
        down.last = cell
        send(cell.drag())
    }

    fun finish(target: TerminalMouseTarget?, x: Float, y: Float) {
        val down = press ?: return
        release(if (target == down.target) target.cellAt(x, y) ?: down.last else down.last)
    }

    fun interruptIf(cancelled: Boolean, extraPointer: Boolean): Boolean {
        if (!cancelled && !extraPointer) return false
        cancel()
        return true
    }

    fun cancel() { press?.let { release(it.last) } }

    private fun release(cell: TerminalMouseCell) {
        press = null
        send(cell.release())
    }
}
