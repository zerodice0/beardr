package io.github.zerodice0.beardr

internal data class TerminalImeInsets(val animatedBottom: Int? = null, val targetReady: Boolean = false)

internal class TerminalImeAnimation<T : Any> {
    private var active: T? = null
    var insets = TerminalImeInsets()
        private set

    val pending: T? get() = active.takeUnless { insets.targetReady }

    fun prepare(animation: T, currentBottom: Int?) {
        active = animation
        insets = TerminalImeInsets(insets.animatedBottom ?: currentBottom)
    }

    fun start(animation: T) {
        if (animation === active) insets = insets.copy(targetReady = true)
    }

    fun progress(running: List<T>, bottom: Int) {
        if (insets.targetReady && running.any { it === active }) insets = insets.copy(animatedBottom = bottom)
    }

    fun end(animation: T) {
        if (animation !== active) return
        active = null
        insets = TerminalImeInsets()
    }

    fun cancelPending(animation: T) {
        if (animation === pending) end(animation)
    }
}

internal data class TerminalImeViewport(val visibleInset: Int = 0, val targetInset: Int = 0, val early: Boolean = false) {
    fun measure(width: Int, visibleHeight: Int): TerminalViewport {
        val fullHeight = visibleHeight + visibleInset
        return TerminalViewport(width, fullHeight, (fullHeight - targetInset).coerceAtLeast(1), early)
    }
}

internal data class TerminalViewport(val width: Int, val height: Int, val gridHeight: Int, val early: Boolean)

// Set false to show the terminal background below the reduced grid while the IME opens.
private const val RETAIN_IME_LOWER_ROWS = true

internal data class TerminalDrawSize(val width: Int, val height: Int, val gridHeight: Int, val fontPixels: Float) {
    fun retainLowerRows(previous: TerminalDrawSize?, early: Boolean): Boolean =
        RETAIN_IME_LOWER_ROWS && early && previous != null && gridHeight < previous.gridHeight &&
            width == previous.width && height == previous.height && fontPixels == previous.fontPixels
}

internal fun nextTerminalDrawSize(previous: TerminalDrawSize?, viewport: TerminalViewport?,
    bufferWidth: Int, bufferHeight: Int, fontPixels: Float): TerminalDrawSize? {
    // Keep drawing with the previous grid until GL has the buffer requested by layout.
    if (viewport != null && (viewport.width != bufferWidth || viewport.height != bufferHeight)) return null
    val next = TerminalDrawSize(bufferWidth, bufferHeight, viewport?.gridHeight ?: bufferHeight, fontPixels)
    return next.takeUnless { it == previous }
}
