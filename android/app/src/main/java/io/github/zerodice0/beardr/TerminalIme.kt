package io.github.zerodice0.beardr

internal data class PreeditAnchor(val x: Int, val y: Int)

internal fun preeditAnchor(positions: IntArray, frameGeneration: Int?, generation: Int,
    width: Int, height: Int): PreeditAnchor? {
    if (frameGeneration != generation) return null
    if (positions[0] >= 0) return PreeditAnchor(positions[0], positions[1])
    // Without a visible caret, don't place composition over unrelated terminal text.
    val x = positions[4]; val y = positions[5]
    return if (x in 0 until width && y in 0 until height) PreeditAnchor(x, y) else null
}

internal fun shouldRestartTerminalIme(ready: Boolean, focused: Boolean,
    bindingGeneration: Int?, generation: Int): Boolean = ready && focused && bindingGeneration != generation
