package io.github.zerodice0.beardr

internal data class PreeditAnchor(val x: Int, val y: Int)

internal fun preeditAnchor(positions: IntArray?, width: Int, height: Int): PreeditAnchor? {
    if (positions == null) return null
    fun inside(x: Int, y: Int) = x in 0 until width && y in 0 until height
    val x = positions[4]; val y = positions[5]
    // The drawn block can extend left from a logical caret inside a wide cell.
    if (inside(x, y)) return PreeditAnchor(x, y)
    return if (positions[2] > 0 && inside(positions[0], positions[1])) PreeditAnchor(positions[0], positions[1]) else null
}

internal fun terminalImeBindingLive(valid: Boolean, current: Boolean, ready: Boolean,
    bindingGeneration: Int, generation: Int): Boolean = valid && current && ready && bindingGeneration == generation

internal inline fun dispatchTerminalExternalInput(finishComposition: () -> Unit, clearContext: () -> Unit, send: () -> Unit) {
    finishComposition()
    clearContext()
    send()
}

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

/** An IME commit after control characters are removed; [multiline] means a line break remains. */
internal data class ImeCommit(val text: String, val multiline: Boolean)

/**
 * Screens one IME commit the way the web client screens a paste: everything in the C0 and C1
 * control sets except tab, line feed and carriage return is dropped. A single code point is a
 * key the IME maps to text (Esc, Tab, Enter), not pasted content, so it passes unchanged.
 */
internal fun screenImeCommit(value: String): ImeCommit {
    if (value.codePointCount(0, value.length) < 2) return ImeCommit(value, false)
    val text = buildString(value.length) {
        for (char in value) if (char.category != CharCategory.CONTROL || char == '\t' || char == '\n' || char == '\r') append(char)
    }
    return ImeCommit(text, text.any { it == '\n' || it == '\r' })
}

/**
 * Holds one multi-line commit until the user decides. Nothing is sent while a request is
 * pending, and a decision only releases the text when the terminal it was typed into is still
 * the one that is attached.
 */
internal class TerminalPasteGate {
    class Request(val text: String, val generation: Int)

    var pending: Request? = null
        private set

    fun hold(text: String, generation: Int): Request = Request(text, generation).also { pending = it }

    fun cancel() { pending = null }

    /** The text to send for [request], or null when it was cancelled, replaced or went stale. */
    fun resolve(request: Request, confirm: Boolean, generation: Int, ready: Boolean): String? {
        if (pending !== request) return null
        pending = null
        return request.text.takeIf { confirm && ready && request.generation == generation }
    }
}
