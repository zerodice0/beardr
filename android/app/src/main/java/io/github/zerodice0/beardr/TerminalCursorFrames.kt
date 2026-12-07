package io.github.zerodice0.beardr

/** The GL thread publishes immutable positions; the UI also reads them on a tap or IME edit. */
internal class TerminalCursorFrames {
    private class Frame(val generation: Int, val positions: IntArray)
    private var owner: Thread? = null
    private var snapshotGeneration: Int? = null
    @Volatile private var latest: Frame? = null

    fun rendererCreated(thread: Thread): Boolean {
        if (owner === thread) return false
        val replaced = owner != null
        owner = thread
        snapshotGeneration = null
        latest = null
        return replaced
    }

    fun ownsRenderer(thread: Thread): Boolean = owner === thread
    fun hasSnapshot(generation: Int): Boolean = snapshotGeneration == generation
    fun receivedSnapshot(generation: Int) { snapshotGeneration = generation }
    fun positions(generation: Int): IntArray? = latest?.takeIf { it.generation == generation }?.positions

    fun publish(generation: Int, positions: IntArray): Boolean {
        if (!hasSnapshot(generation) || positions(generation)?.contentEquals(positions) == true) return false
        latest = Frame(generation, positions)
        return true
    }
}

internal fun projectTerminalCursor(rect: IntArray, scale: Float, x: Float, y: Float, scrolled: Boolean) {
    if (rect[2] > 0) {
        rect[0] = (x + (rect[0] - x) * scale).toInt()
        rect[1] = (y + (rect[1] - y) * scale).toInt()
        rect[2] = (rect[2] * scale).toInt().coerceAtLeast(1)
        rect[3] = (rect[3] * scale).toInt().coerceAtLeast(1)
    }
    if (scrolled) {
        rect[4] = -1; rect[5] = -1
    } else if (rect[4] >= 0 && rect[5] >= 0) {
        rect[4] = (x + (rect[4] - x) * scale).toInt()
        rect[5] = (y + (rect[5] - y) * scale).toInt()
    }
}
