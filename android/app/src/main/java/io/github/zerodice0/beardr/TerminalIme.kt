package io.github.zerodice0.beardr

internal data class PreeditAnchor(val x: Int, val y: Int)

internal fun preeditAnchor(positions: IntArray?, width: Int, height: Int): PreeditAnchor? {
    if (positions == null) return null
    fun inside(x: Int, y: Int) = x in 0 until width && y in 0 until height
    if (positions[2] > 0 && inside(positions[0], positions[1])) return PreeditAnchor(positions[0], positions[1])
    // Without an on-screen caret, don't place composition over unrelated terminal text.
    val x = positions[4]; val y = positions[5]
    return if (inside(x, y)) PreeditAnchor(x, y) else null
}

internal fun terminalImeBindingLive(valid: Boolean, current: Boolean, ready: Boolean,
    bindingGeneration: Int, generation: Int): Boolean = valid && current && ready && bindingGeneration == generation

/** One check after the normal view focus handoff, using the binding present at that time. */
internal class TerminalImeRequest {
    private var pending = false
    private var show = false

    fun schedule(showKeyboard: Boolean): Boolean {
        show = show || showKeyboard
        if (pending) return false
        pending = true
        return true
    }

    fun cancel() { pending = false; show = false }

    fun run(ready: Boolean, focused: Boolean, liveBinding: Boolean, restart: () -> Unit, open: () -> Unit) {
        if (!pending) return
        val showKeyboard = show
        cancel()
        if (!ready || !focused) return
        if (!liveBinding) restart()
        if (showKeyboard) open()
    }
}
