package io.github.zerodice0.beardr

import android.content.Context
import android.graphics.Color
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.os.Build
import android.text.SpannableStringBuilder
import android.util.TypedValue
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.ExtractedText
import android.view.inputmethod.ExtractedTextRequest
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.view.inputmethod.SurroundingText
import android.view.inputmethod.TextAttribute
import android.widget.FrameLayout
import android.widget.TextView
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt

/** Mirrors only the editable input suffix. Preedit stays on the phone until committed. */
internal class TerminalInputView(context: Context, private val surface: TerminalSurface, private val onText: (String) -> Unit,
    private val onKeys: (String) -> Unit, private val onScroll: (Int, Int, Int) -> Unit,
    private val onPinch: (Int?) -> Unit, private val onFont: (Int) -> Unit, private val onInteract: () -> Unit,
    private val onLink: (TerminalLink) -> Unit,
    private val mouseTarget: (Int, Int) -> TerminalMouseTarget? = { _, _ -> null },
    private val mouseMode: () -> Boolean = { false },
    private val onCopy: ((String) -> Unit)? = null) : FrameLayout(context) {
    private val imm = context.getSystemService(InputMethodManager::class.java)
    private val preedit = TextView(context).apply {
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
        setTextColor(Color.BLACK); setBackgroundColor(0xff91ddcb.toInt())
        typeface = resources.getFont(R.font.d2coding_regular)
        isSingleLine = true
        visibility = GONE
    }
    private var connection: TerminalConnection? = null
    private var imeReady = true
    private val imeRequest = TerminalImeRequest()
    private val checkIme = Runnable {
        imeRequest.run(imeReady, isFocused && hasWindowFocus(), connection?.live() == true,
            { imm.restartInput(this) }, { imm.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT) })
    }
    // Run after the next frame's focus traversal, not during requestFocus or an IMM query.
    private val afterFocusTraversal = Runnable { post(checkIme) }
    private val selection = TerminalTouchSelection(this, surface, onCopy)
    var cellSize = intArrayOf(1, 1)
        set(value) {
            if (!field.contentEquals(value)) selection.clear()
            field = value
            selection.cellWidth = value[0].coerceAtLeast(1)
            selection.cellHeight = value[1].coerceAtLeast(1)
        }
    private var startX = 0f
    private var startY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private var dragY = 0f
    private var dragging = false
    private var dismissSelection = false
    private var downTime = 0L
    private val tapTargets = TerminalTapTargets(surface::readTapTarget)
    var paneAgent: String?
        get() = tapTargets.paneAgent
        set(value) {
            if (tapTargets.paneAgent == value) return
            tapTargets.paneAgent = value
            requestLayout()
        }
    var caretCoveredInWindow: ((Float, Float) -> Boolean)? = null
    private class Tap(var first: TerminalTapTarget = TerminalTapTarget(null, false))
    private var tap: Tap? = null
    private val mouseDrag = TerminalMouseDrag(::sendExternalInput, onText)
    private val hold = Runnable {
        if (!dragging && pinch == null && !mouseMode()) { tap = null; selection.start(lastX, lastY) }
    }
    private fun currentMouseTarget() = mouseTarget(cellSize[0], cellSize[1])
    fun cancelMouseDrag() = mouseDrag.cancel()
    private data class Pinch(val first: Int, val second: Int, val span: Float, val base: Int,
        val x: Float, val y: Float, var preview: Float = base.toFloat(), var lifted: Boolean = false,
        var cancelled: Boolean = false)
    private var pinch: Pinch? = null
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val tapSlop = 8f * resources.displayMetrics.density
    init {
        addView(surface, LayoutParams(-1, -1))
        addView(selection.highlight, LayoutParams(-1, -1))
        addView(preedit, LayoutParams(-2, -2))
        addView(selection.button, LayoutParams(-2, -2))
    }
    var imeViewport = TerminalImeViewport()
        set(value) {
            if (field == value) return
            field = value
            requestLayout()
        }

    private var panForIme = false

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val visibleHeight = MeasureSpec.getSize(heightMeasureSpec)
        val viewport = imeViewport.measure(MeasureSpec.getSize(widthMeasureSpec), visibleHeight, paneAgent)
        val pan = paneAgent == "omp" && viewport.height > visibleHeight
        if (panForIme != pan) {
            panForIme = pan
            surface.observeCursor = pan || preedit.text.isNotEmpty()
        }
        // Clip the same full-height surface, selection and preedit together.
        surface.layoutParams.height = viewport.height
        selection.highlight.layoutParams.height = viewport.height
        surface.setViewport(viewport)
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        super.onLayout(changed, left, top, right, bottom)
        if (panForIme || scrollY != 0) cursorChanged()
    }

    var dismissDpadOnTap: (() -> Boolean)? = null
    var herdrKey: (List<HerdrChord>) -> Boolean = { false }
    var cancelHerdr: () -> Unit = {}
    val canStartHerdr get() = imeReady && pasteGate.pending == null && connection?.isComposing() != true
    private val consumedHerdrKeys = mutableSetOf<Pair<Int, Int>>()
    var keyLatches: () -> Set<String> = { emptySet() }
    var keyNotice: (String?) -> Unit = {}
    fun clearSelection() { removeCallbacks(hold); selection.clear(); tap = null }

    // A multi-line IME commit waits here for the user's decision. The gate belongs to the view,
    // not to an input connection, because the IME drops its connection while the dialog is up.
    private val pasteGate = TerminalPasteGate()
    var pasteRequest by mutableStateOf<TerminalPasteGate.Request?>(null)
        private set

    /** Releases the held text only when [confirm] is true and the same terminal is still attached. */
    fun resolvePaste(request: TerminalPasteGate.Request, confirm: Boolean) {
        val text = pasteGate.resolve(request, confirm, surface.generation, imeReady && isAttachedToWindow)
        pasteRequest = pasteGate.pending
        if (text != null) sendExternalInput { emitText(text) }
    }

    fun cancelPaste() {
        pasteGate.cancel()
        pasteRequest = null
    }
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        cancelMouseDrag()
        clearSelection()
        if (surface.observeCursor) cursorChanged()
    }
    override fun onDetachedFromWindow() {
        cancelHerdr()
        consumedHerdrKeys.clear()
        cancelPaste()
        cancelMouseDrag()
        cancelImeCheck()
        clearSelection()
        super.onDetachedFromWindow()
    }
    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        if (!hasWindowFocus) {
            cancelHerdr()
            consumedHerdrKeys.clear()
        }
        super.onWindowFocusChanged(hasWindowFocus)
        if (hasWindowFocus && isFocused && imeReady) scheduleImeCheck(showKeyboard = false)
    }
    fun cursorChanged() {
        val positions = surface.cursorPositions()
        if (panForIme) {
            val y = terminalImePan(height, surface.height, cellSize[1], positions?.get(5) ?: -1, scrollY)
            scrollTo(0, y)
        } else if (scrollY != 0) scrollTo(0, 0)
        val anchor = if (preedit.text.isNotEmpty()) preeditAnchor(positions, width, surface.height) else null
        preedit.visibility = if (anchor != null) VISIBLE else GONE
        preedit.translationX = (anchor?.x ?: 0).toFloat()
        preedit.translationY = (anchor?.y ?: 0).toFloat()
    }
    private fun updateCursor() {
        val editor = connection?.takeIf { it.live() }
        val composition = editor?.preedit().orEmpty()
        surface.observeCursor = panForIme || composition.isNotEmpty()
        if (preedit.text != composition) preedit.text = composition
        cursorChanged()
        editor?.publish()
    }
    fun setImeReady(ready: Boolean) {
        if (!ready) cancelHerdr()
        if (imeReady == ready) return
        imeReady = ready
        if (ready) {
            if (isFocused && hasWindowFocus()) scheduleImeCheck(showKeyboard = false)
        } else {
            cancelPaste()
            cancelImeCheck()
            updateCursor()
        }
    }
    private fun scheduleImeCheck(showKeyboard: Boolean) {
        if (imeRequest.schedule(showKeyboard)) postOnAnimation(afterFocusTraversal)
    }
    private fun cancelImeCheck() {
        removeCallbacks(afterFocusTraversal)
        removeCallbacks(checkIme)
        imeRequest.cancel()
    }
    fun showKeyboard() {
        if (!imeReady) return
        isFocusableInTouchMode = true
        if (requestFocus()) scheduleImeCheck(showKeyboard = true)
    }
    fun closeEditor(hideKeyboard: Boolean = true) {
        cancelHerdr()
        cancelPaste()
        cancelMouseDrag()
        cancelImeCheck()
        clearSelection()
        pinch?.let { cancelPreview(it) }
        connection?.discard(); connection = null
        if (hideKeyboard) imm.hideSoftInputFromWindow(windowToken, 0)
        clearFocus()
    }
    override fun onCheckIsTextEditor() = true
    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        if (!imeReady) return null
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        outAttrs.initialSelStart = 0; outAttrs.initialSelEnd = 0
        connection?.discard()
        return TerminalConnection(surface.generation).also { connection = it }
    }
    private fun readTapTarget(x: Float, y: Float, result: (TerminalTapTarget) -> Unit) {
        tapTargets.readTapTarget(x, y, cellSize[0], cellSize[1], surface.cursorPositions(),
            resources.displayMetrics.density, mouseMode, ::caretVisibleAt, result)
    }

    private fun caretVisibleAt(x: Float, y: Float): Boolean {
        val visible = Rect()
        if (!getLocalVisibleRect(visible) || x < visible.left || x >= visible.right || y < visible.top || y >= visible.bottom) return false
        // Android view clipping does not include Compose siblings drawn over the terminal.
        val covered = caretCoveredInWindow ?: return true
        val origin = IntArray(2)
        getLocationInWindow(origin)
        return !covered(origin[0] + x, origin[1] + y - scrollY)
    }

    override fun onInterceptTouchEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked != MotionEvent.ACTION_DOWN) return false
        val button = selection.button
        val y = ev.y + scrollY
        return button.visibility != VISIBLE || ev.x < button.left || ev.x >= button.right || y < button.top || y >= button.bottom
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        // ViewGroup already offsets events to children, but not its own touch handler.
        val offset = scrollY.toFloat()
        if (offset == 0f) return terminalTouch(event)
        event.offsetLocation(0f, offset)
        return try { terminalTouch(event) } finally { event.offsetLocation(0f, -offset) }
    }

    private fun terminalTouch(event: MotionEvent): Boolean {
        val action = event.actionMasked
        if (mouseDrag.interruptIf(cancelled = action == MotionEvent.ACTION_CANCEL,
                extraPointer = action == MotionEvent.ACTION_POINTER_DOWN)) clearSelection()
        if (action == MotionEvent.ACTION_DOWN) { mouseDrag.beginStroke(); cancelPinch(); onInteract() }
        if (handlePinch(event)) return true
        val moved = abs(event.y - startY) > slop || abs(event.x - startX) > slop
        val movedForTap = hypot(event.x - startX, event.y - startY) >= tapSlop
        when (action) {
            MotionEvent.ACTION_DOWN -> {
                dismissSelection = selection.visible
                clearSelection()
                startX = event.x; startY = event.y; lastX = event.x; lastY = event.y; dragY = event.y
                downTime = event.eventTime
                dragging = false
                if (!dismissSelection) {
                    val next = Tap()
                    tap = next
                    readTapTarget(startX, startY) { next.first = it }
                }
                if (onCopy != null && !mouseMode()) postDelayed(hold, 500)
            }
            MotionEvent.ACTION_MOVE -> {
                lastX = event.x; lastY = event.y
                if (moved) {
                    if (!dragging && !selection.active) mouseDrag.start(mouseMode(), startX, startY, ::currentMouseTarget)
                    dragging = true
                    removeCallbacks(hold)
                }
                if (moved || movedForTap) tap = null
                if (mouseDrag.ownsStroke) {
                    mouseDrag.move(currentMouseTarget(), event.x, event.y)
                } else if (selection.active) {
                    if (dragging) selection.extend(event.x, event.y)
                } else if (dragging) {
                    val steps = ((dragY - event.y) / cellSize[1].coerceAtLeast(1)).toInt().coerceIn(-32, 32)
                    if (steps != 0) {
                        dragY -= steps * cellSize[1]
                        // Dragging the content down reveals older rows (wheel up).
                        onScroll(-steps, (event.x / cellSize[0]).toInt().coerceAtLeast(0), (event.y / cellSize[1]).toInt().coerceAtLeast(0))
                    }
                }
            }
            MotionEvent.ACTION_UP -> {
                removeCallbacks(hold)
                if (mouseDrag.ownsStroke) {
                    mouseDrag.finish(currentMouseTarget(), event.x, event.y)
                    return true
                }
                val isTap = !dragging && !moved && !movedForTap && event.eventTime - downTime <= 300
                val dismissedDpad = isTap && dismissDpadOnTap?.invoke() == true
                val candidate = tap
                when (terminalTouchRelease(isTap, dismissedDpad, selection.active, candidate != null)) {
                    TerminalTouchRelease.IGNORE -> tap = null
                    TerminalTouchRelease.FINISH_SELECTION -> {
                        if (dragging || moved) selection.extend(event.x, event.y)
                        selection.finish()
                    }
                    TerminalTouchRelease.RESOLVE_TAP -> if (candidate != null) resolveTap(candidate, event.x, event.y)
                }
            }
        }
        return true
    }
    private fun resolveTap(candidate: Tap, x: Float, y: Float) = resolveTerminalTap(x, y,
        mouseTarget = ::currentMouseTarget,
        readTarget = { readTapTarget(x, y, it) },
        takeCandidate = {
            if (tap !== candidate) null else {
                tap = null
                candidate.first
            }
        },
        openLink = onLink,
        externalInput = ::sendExternalInput,
        sendClick = onText,
        openKeyboard = { performClick() })
    private fun handlePinch(event: MotionEvent): Boolean {
        val action = event.actionMasked
        val gesture = pinch ?: run {
            if (action != MotionEvent.ACTION_POINTER_DOWN || event.pointerCount != 2) return false
            val base = surface.fontDp
            val x = (event.getX(0) + event.getX(1)) / 2f
            val y = (event.getY(0) + event.getY(1)) / 2f
            val span = hypot(event.getX(0) - event.getX(1), event.getY(0) - event.getY(1)).coerceAtLeast(1f)
            val start = Pinch(event.getPointerId(0), event.getPointerId(1), span, base, x, y)
            pinch = start
            onPinch(base)
            return true
        }
        if (action == MotionEvent.ACTION_CANCEL || event.pointerCount > 2) cancelPreview(gesture)
        if (action == MotionEvent.ACTION_POINTER_UP) gesture.lifted = true
        if (action == MotionEvent.ACTION_MOVE && !gesture.lifted && !gesture.cancelled) {
            val a = event.findPointerIndex(gesture.first)
            val b = event.findPointerIndex(gesture.second)
            if (a >= 0 && b >= 0) {
                val span = hypot(event.getX(a) - event.getX(b), event.getY(a) - event.getY(b))
                gesture.preview = (gesture.base * span / gesture.span).coerceIn(10f, 26f)
                surface.previewZoom(gesture.preview / gesture.base, gesture.x, gesture.y)
                onPinch(gesture.preview.roundToInt())
            }
        }
        if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
            cancelPinch()
            if (!gesture.cancelled) onFont(gesture.preview.roundToInt())
        }
        return true
    }

    private fun cancelPreview(gesture: Pinch) {
        gesture.cancelled = true
        surface.previewZoom(1f)
        onPinch(null)
    }

    private fun cancelPinch() {
        if (pinch == null) return
        // Do not let a surviving finger turn into a drag or an IME tap.
        dragging = true
        pinch = null
        surface.previewZoom(1f)
        onPinch(null)
    }

    override fun performClick(): Boolean { super.performClick(); showKeyboard(); return true }
    private fun sendExternalInput(action: () -> Unit) {
        // Input typed while a paste awaits its decision would land before it or on another pane.
        if (pasteGate.pending != null) return
        connection?.externalInput(action) ?: action()
    }

    fun sendHerdrPrefix(key: String) = sendExternalInput { emitKey(key) }

    fun sendKey(key: String, raw: String? = null) {
        cancelHerdr()
        when (val input = resolveTerminalKey(key, raw)) {
            is TerminalKeyInput.Text -> sendExternalInput { emitText(input.value) }
            is TerminalKeyInput.Chord -> sendExternalInput { emitKey(input.value) }
            is TerminalKeyInput.Notice -> keyNotice(input.message)
        }
    }

    private fun emitKey(key: String) { keyNotice(null); onKeys(key) }
    private fun emitText(text: String) { keyNotice(null); onText(text) }

    private fun handleKey(event: KeyEvent): Boolean {
        if (event.action == KeyEvent.ACTION_UP) return true
        if (event.action != KeyEvent.ACTION_DOWN) return false
        val editor = connection
        val preedit = editor?.preedit()
        val code = event.keyCode
        val key = when (code) {
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> "enter"
            KeyEvent.KEYCODE_DEL -> "backspace"
            KeyEvent.KEYCODE_FORWARD_DEL -> "delete"
            KeyEvent.KEYCODE_TAB -> "tab"
            KeyEvent.KEYCODE_ESCAPE -> "esc"
            KeyEvent.KEYCODE_DPAD_UP -> "up"
            KeyEvent.KEYCODE_DPAD_DOWN -> "down"
            KeyEvent.KEYCODE_DPAD_LEFT -> "left"
            KeyEvent.KEYCODE_DPAD_RIGHT -> "right"
            KeyEvent.KEYCODE_MOVE_HOME -> "home"
            KeyEvent.KEYCODE_MOVE_END -> "end"
            KeyEvent.KEYCODE_PAGE_UP -> "pageup"
            KeyEvent.KEYCODE_PAGE_DOWN -> "pagedown"
            KeyEvent.KEYCODE_INSERT -> "insert"
            KeyEvent.KEYCODE_CLEAR -> "clear"
            in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> "f${code - KeyEvent.KEYCODE_F1 + 1}"
            else -> null
        }
        if (key == "backspace" && !preedit.isNullOrEmpty()) {
            editor?.deleteSurroundingTextInCodePoints(1, 0)
            return true
        }
        val native = buildSet {
            if (event.isCtrlPressed) add("ctrl")
            if (event.isAltPressed) add("alt")
            if (event.isShiftPressed) add("shift")
            if (event.isMetaPressed) add("super")
        }
        fun unicode(cp: Int) = if (cp > 0 && Character.isValidCodePoint(cp)) String(Character.toChars(cp)) else null
        val cp = event.unicodeChar
        val text = unicode(cp)
        val layoutText = unicode(event.getUnicodeChar(event.metaState and
            (KeyEvent.META_SHIFT_MASK or KeyEvent.META_CAPS_LOCK_ON or KeyEvent.META_NUM_LOCK_ON)))
        val letter = if (code in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z) ('a' + (code - KeyEvent.KEYCODE_A)).toString() else null
        // Android has no AltGraph flag. A distinct printable Right Alt mapping
        // belongs to the hardware layout, not the terminal shortcut handler.
        val altGraph = event.metaState and KeyEvent.META_ALT_RIGHT_ON != 0 && text != null &&
            !Character.isISOControl(cp) && text != layoutText
        val held = keyLatches()
        val shortcutText = text?.takeUnless { Character.isISOControl(cp) } ?: layoutText
        if (preedit.isNullOrEmpty() && physicalClipboardKey(shortcutText, held, native)) return false
        val chord = physicalInputChord(key, shortcutText, letter, held, native, preedit, altGraph)
        if (chord != null || key != null) { sendKey(chord ?: key.orEmpty()); return true }
        if (text == null || Character.isISOControl(cp)) return false
        // This is already a physical key decision, not a new IME commit.
        editor?.commitHardwareText(text) ?: emitText(text)
        return true
    }
    // The IME may convert the command key to Hangul before dispatchKeyEvent is called.
    // InputConnection.sendKeyEvent intentionally bypasses this physical-only path.
    override fun dispatchKeyEventPreIme(event: KeyEvent): Boolean =
        interceptHerdr(event) || super.dispatchKeyEventPreIme(event)

    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        interceptHerdr(event) || handleKey(event) || super.dispatchKeyEvent(event)

    fun interceptHerdr(event: KeyEvent): Boolean {
        if (event.flags and KeyEvent.FLAG_SOFT_KEYBOARD != 0 || event.deviceId == android.view.KeyCharacterMap.VIRTUAL_KEYBOARD) return false
        val code = event.keyCode
        val identity = event.deviceId to code
        if (event.action == KeyEvent.ACTION_UP) return consumedHerdrKeys.remove(identity)
        if (event.action != KeyEvent.ACTION_DOWN || KeyEvent.isModifierKey(code) || event.isSystem ||
            code == KeyEvent.KEYCODE_BACK || code == KeyEvent.KEYCODE_UNKNOWN) return false
        if (event.repeatCount > 0) return identity in consumedHerdrKeys
        consumedHerdrKeys.remove(identity)
        if (!canStartHerdr || keyLatches().isNotEmpty()) {
            cancelHerdr()
            return false
        }
        val physical = when (code) {
            in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> ('a' + (code - KeyEvent.KEYCODE_A)).toString()
            in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> (code - KeyEvent.KEYCODE_0).toString()
            in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> "f${code - KeyEvent.KEYCODE_F1 + 1}"
            KeyEvent.KEYCODE_DPAD_UP -> "up"
            KeyEvent.KEYCODE_DPAD_DOWN -> "down"
            KeyEvent.KEYCODE_DPAD_LEFT -> "left"
            KeyEvent.KEYCODE_DPAD_RIGHT -> "right"
            KeyEvent.KEYCODE_ESCAPE -> "esc"
            KeyEvent.KEYCODE_ENTER -> "enter"
            KeyEvent.KEYCODE_DEL -> "backspace"
            KeyEvent.KEYCODE_TAB -> "tab"
            KeyEvent.KEYCODE_FORWARD_DEL -> "delete"
            KeyEvent.KEYCODE_MOVE_HOME -> "home"
            KeyEvent.KEYCODE_MOVE_END -> "end"
            KeyEvent.KEYCODE_PAGE_UP -> "pageup"
            KeyEvent.KEYCODE_PAGE_DOWN -> "pagedown"
            KeyEvent.KEYCODE_INSERT -> "insert"
            KeyEvent.KEYCODE_MINUS -> "minus"
            KeyEvent.KEYCODE_SPACE -> "space"
            else -> null
        }
        val mods = buildSet {
            if (event.isCtrlPressed) add("ctrl")
            if (event.isAltPressed) add("alt")
            if (event.isShiftPressed) add("shift")
            if (event.isMetaPressed) add("super")
        }
        val cp = event.getUnicodeChar(event.metaState and KeyEvent.META_SHIFT_MASK)
        val generated = if (Character.isValidCodePoint(cp) && !Character.isISOControl(cp)) String(Character.toChars(cp)) else null
        if (physicalClipboardKey(physical, emptySet(), mods) || physicalClipboardKey(generated, emptySet(), mods) ||
            code == KeyEvent.KEYCODE_PASTE ||
            code == KeyEvent.KEYCODE_INSERT && event.isShiftPressed || cp and android.view.KeyCharacterMap.COMBINING_ACCENT != 0 ||
            event.metaState and KeyEvent.META_ALT_RIGHT_ON != 0 && event.unicodeChar != cp) {
            cancelHerdr()
            return false
        }
        val candidates = buildList {
            physical?.let { add(HerdrChord(it, mods)) }
            generated?.let {
                add(HerdrChord(it.lowercase(), mods))
                if (it.first().code > 127 && "shift" in mods) add(HerdrChord(it, mods - "shift"))
            }
        }
        if (!herdrKey(candidates)) return false
        consumedHerdrKeys.add(identity)
        return true
    }

    private inner class TerminalConnection(val generation: Int) : BaseInputConnection(this@TerminalInputView, true) {
        private val buffer = SpannableStringBuilder()
        // The known remote suffix, not a queue: retaining it must never resend it.
        private var delivered = ""
        // The IME can read submitted lines, but the terminal cannot edit them.
        private var submittedEnd = 0
        // Recomposition may replace delivered text. Keep its original remotely
        // until commit; newly inserted preedit has an empty original.
        private var composingOriginal = ""
        private var valid = true
        private var batchDepth = 0
        private var operationDepth = 0
        private var batchDelivery: Pair<String, String>? = null


        init { Selection.setSelection(buffer, 0) }
        fun live() = terminalImeBindingLive(valid, connection === this, imeReady, generation, surface.generation)
        private fun adopt() = live()
        fun isEditing() = operationDepth > 0 || batchDepth > 0
        fun publish() {
            imm.updateSelection(this@TerminalInputView, Selection.getSelectionStart(buffer), Selection.getSelectionEnd(buffer),
                getComposingSpanStart(buffer), getComposingSpanEnd(buffer))
        }
        override fun getEditable(): Editable = buffer
        override fun getHandler(): Handler = Handler(Looper.getMainLooper())
        fun isComposing() = getComposingSpanStart(buffer) >= 0
        fun preedit(): String {
            val start = getComposingSpanStart(buffer)
            return if (start >= 0 && getComposingSpanEnd(buffer) > start) buffer.substring(start, getComposingSpanEnd(buffer)) else ""
        }

        private inline fun edit(body: () -> Boolean): Boolean {
            // Edits made while a paste awaits its decision are refused, so cancelling leaves nothing sent.
            if (!adopt() || pasteGate.pending != null) return false
            cancelHerdr()
            operationDepth++
            try {
                return body()
            } finally {
                operationDepth--
                if (!isEditing() && live()) {
                    trimContext()
                    updateCursor()
                }
            }
        }

        private fun duplicate(source: String, value: String): Boolean {
            if (batchDepth == 0 || value.isEmpty()) return false
            val previous = batchDelivery
            if (previous != null && previous.first != source && previous.second == value) {
                batchDelivery = null
                return true
            }
            batchDelivery = source to value
            return false
        }

        override fun beginBatchEdit(): Boolean {
            if (!adopt()) return false
            if (batchDepth++ == 0) batchDelivery = null
            return true
        }

        override fun endBatchEdit(): Boolean {
            if (!live() || batchDepth == 0) return false
            if (--batchDepth == 0) batchDelivery = null
            if (!isEditing()) {
                trimContext()
                updateCursor()
            }
            return true
        }

        private fun clearContext() {
            removeComposingSpans(buffer)
            buffer.clear()
            Selection.setSelection(buffer, 0)
            delivered = ""
            submittedEnd = 0
            composingOriginal = ""
        }

        private fun clearCommittedContext() {
            // IMM suppresses unchanged selections. Report the intermediate postcommit
            // state so clearing back to its cached selection still notifies the IME.
            imm.updateSelection(this@TerminalInputView,
                Selection.getSelectionStart(buffer), Selection.getSelectionEnd(buffer),
                getComposingSpanStart(buffer), getComposingSpanEnd(buffer))
            clearContext()
        }

        fun discard() {
            valid = false
            batchDepth = 0
            batchDelivery = null
            clearContext()
            if (connection === this) {
                surface.observeCursor = panForIme
                preedit.text = ""
                preedit.visibility = GONE
            }
        }

        fun externalInput(action: () -> Unit) {
            edit {
                // External input may move the cursor or run commands; it isn't editable terminal history.
                dispatchTerminalExternalInput({ finishComposingText() }, ::clearContext, action)
                true
            }
        }

        private fun boundaryBefore(text: CharSequence, offset: Int): Int =
            if (offset > 0 && offset < text.length &&
                Character.isHighSurrogate(text[offset - 1]) && Character.isLowSurrogate(text[offset])) offset - 1
            else offset

        private fun boundaryAfter(text: CharSequence, offset: Int): Int =
            if (boundaryBefore(text, offset) != offset) offset + 1 else offset

        private fun normalizeSelection() {
            val start = Selection.getSelectionStart(buffer).coerceIn(submittedEnd, buffer.length)
            val end = Selection.getSelectionEnd(buffer).coerceIn(submittedEnd, buffer.length)
            if (start == end) Selection.setSelection(buffer, boundaryBefore(buffer, start))
            else if (start < end) Selection.setSelection(buffer,
                boundaryBefore(buffer, start), boundaryAfter(buffer, end))
            else Selection.setSelection(buffer, boundaryAfter(buffer, start), boundaryBefore(buffer, end))
        }

        private fun committedText(): String {
            val start = getComposingSpanStart(buffer)
            val end = getComposingSpanEnd(buffer)
            if (start < 0 || end < start) return buffer.toString()
            return buildString(buffer.length - (end - start) + composingOriginal.length) {
                append(buffer, 0, start)
                append(composingOriginal)
                append(buffer, end, buffer.length)
            }
        }

        private fun reconcile(unknownBefore: Int = 0, unknownAfter: Int = 0) {
            val target = committedText()
            var common = submittedEnd
            if (unknownBefore == 0) {
                val limit = minOf(delivered.length, target.length)
                while (common < limit && delivered[common] == target[common]) common++
                common = boundaryBefore(delivered, common)
                common = boundaryBefore(target, common)
            }
            // The physical cursor stays at the end of the known suffix. An edit
            // inside it rewrites only the changed suffix, one BS per codepoint.
            repeat(Character.codePointCount(delivered, common, delivered.length) + unknownBefore) {
                emitKey("backspace")
            }
            repeat(unknownAfter) { emitKey("delete") }
            if (common < target.length) emitText(target.substring(common))
            delivered = target
        }

        private fun trimContext() {
            // Never shift coordinates under an active composition. Retain
            // headroom so a long command does not rebase after every syllable.
            if (getComposingSpanStart(buffer) >= 0 || buffer.length <= 4096) return
            val cut = boundaryAfter(buffer, buffer.length - 2048)
            val start = Selection.getSelectionStart(buffer)
            val end = Selection.getSelectionEnd(buffer)
            buffer.delete(0, cut)
            delivered = delivered.substring(cut)
            submittedEnd = (submittedEnd - cut).coerceAtLeast(0)
            Selection.setSelection(buffer, (start - cut).coerceAtLeast(0), (end - cut).coerceAtLeast(0))
        }

        override fun getExtractedText(request: ExtractedTextRequest?, flags: Int): ExtractedText? {
            if (!live()) return null
            return ExtractedText().apply {
                text = if (request != null && request.flags and InputConnection.GET_TEXT_WITH_STYLES != 0)
                    SpannableStringBuilder(buffer) else buffer.toString()
                startOffset = 0
                partialStartOffset = -1
                partialEndOffset = -1
                selectionStart = Selection.getSelectionStart(buffer)
                selectionEnd = Selection.getSelectionEnd(buffer)
                this.flags = if (selectionStart != selectionEnd) ExtractedText.FLAG_SELECTING else 0
            }
        }

        override fun getSurroundingText(beforeLength: Int, afterLength: Int, flags: Int): SurroundingText? {
            if (Build.VERSION.SDK_INT < 31 || !live() || beforeLength < 0 || afterLength < 0) return null
            val selectionStart = Selection.getSelectionStart(buffer)
            val selectionEnd = Selection.getSelectionEnd(buffer)
            val left = minOf(selectionStart, selectionEnd)
            val right = maxOf(selectionStart, selectionEnd)
            val start = boundaryBefore(buffer, left - minOf(beforeLength, left))
            val end = boundaryAfter(buffer, right + minOf(afterLength, buffer.length - right))
            val text = if (flags and InputConnection.GET_TEXT_WITH_STYLES != 0)
                SpannableStringBuilder(buffer, start, end) else buffer.substring(start, end)
            return SurroundingText(text, selectionStart - start, selectionEnd - start, start)
        }

        override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean = edit {
            if (getComposingSpanStart(buffer) < 0) {
                val start = minOf(Selection.getSelectionStart(buffer), Selection.getSelectionEnd(buffer))
                val end = maxOf(Selection.getSelectionStart(buffer), Selection.getSelectionEnd(buffer))
                composingOriginal = buffer.substring(start, end)
            }
            super.setComposingText(text ?: "", newCursorPosition)
            normalizeSelection()
            if (getComposingSpanStart(buffer) < 0) {
                composingOriginal = ""
                reconcile()
            }
            true
        }

        override fun setComposingRegion(start: Int, end: Int): Boolean = edit {
            if (start !in submittedEnd..buffer.length || end !in submittedEnd..buffer.length) return@edit false
            val left = boundaryBefore(buffer, minOf(start, end))
            val right = boundaryAfter(buffer, maxOf(start, end))
            val oldStart = getComposingSpanStart(buffer)
            val oldEnd = getComposingSpanEnd(buffer)
            // Moving/extending the span must not deliver preedit that remains
            // inside it. Only text left outside the new composing region commits.
            val overlaps = oldStart >= 0 &&
                ((left < oldEnd && right > oldStart) ||
                    (oldStart == oldEnd && left <= oldStart && right >= oldEnd))
            composingOriginal = if (overlaps) buildString {
                if (left < oldStart) append(buffer, left, minOf(right, oldStart))
                append(composingOriginal)
                if (right > oldEnd) append(buffer, maxOf(left, oldEnd), right)
            } else buffer.substring(left, right)
            val result = super.setComposingRegion(left, right)
            reconcile()
            result
        }

        override fun setSelection(start: Int, end: Int): Boolean = edit {
            if (start !in 0..buffer.length || end !in 0..buffer.length ||
                boundaryBefore(buffer, start) != start || boundaryBefore(buffer, end) != end) return@edit false
            super.setSelection(start, end)
        }

        override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean = edit {
            val value = text?.toString().orEmpty()
            val enter = value == "\n" || value == "\r\n"
            if (duplicate("commit", if (enter) "\n" else value)) return@edit true
            val chord = softTextChord(value, keyLatches(), isComposing())
            when {
                chord != null -> { sendKey(chord); true }
                enter -> { submitLine(); true }
                else -> commitScreened(value, newCursorPosition)
            }
        }

        // Several characters in one commit may be pasted content: strip control characters and
        // hold anything that still contains a line break, which could run commands on arrival.
        private fun commitScreened(value: String, newCursorPosition: Int): Boolean {
            val screened = screenImeCommit(value)
            if (!screened.multiline) return commitReplacement(screened.text, newCursorPosition)
            holdPaste(screened.text)
            return true
        }

        private fun holdPaste(text: String) {
            // Deliver the preedit first, as the dialog takes focus and the IME will drop its context.
            finishComposingText()
            clearCommittedContext()
            pasteRequest = pasteGate.hold(text, surface.generation)
        }

        fun commitHardwareText(value: String): Boolean = edit { commitReplacement(value, 1) }

        private fun submitLine() {
            finishComposingText()
            // A soft IME expects a newline insertion, not a jump back to zero.
            // Keep matching local coordinates without sending the newline twice.
            buffer.append('\n')
            Selection.setSelection(buffer, buffer.length)
            delivered = buffer.toString()
            submittedEnd = buffer.length
            emitKey("enter")
        }

        private fun commitReplacement(value: String, newCursorPosition: Int): Boolean {
            super.commitText(value, newCursorPosition)
            composingOriginal = ""
            normalizeSelection()
            val literal = value.none { it.isISOControl() }
            reconcile()
            if (!literal) clearCommittedContext()
            return true
        }

        override fun finishComposingText(): Boolean = edit {
            if (getComposingSpanStart(buffer) < 0) return@edit true
            val literal = (submittedEnd until buffer.length).none { buffer[it].isISOControl() }
            super.finishComposingText()
            composingOriginal = ""
            reconcile()
            if (!literal) clearCommittedContext()
            true
        }

        // Attribute overloads have the same atomic legacy behavior. Base.replaceText
        // must not finish and deliver the old preedit before replacing it.
        override fun setComposingText(text: CharSequence, newCursorPosition: Int, textAttribute: TextAttribute?): Boolean =
            setComposingText(text, newCursorPosition)
        override fun setComposingRegion(start: Int, end: Int, textAttribute: TextAttribute?): Boolean =
            setComposingRegion(start, end)
        override fun commitText(text: CharSequence, newCursorPosition: Int, textAttribute: TextAttribute?): Boolean =
            commitText(text, newCursorPosition)
        override fun replaceText(start: Int, end: Int, text: CharSequence, newCursorPosition: Int,
            textAttribute: TextAttribute?): Boolean = edit {
            if (start !in submittedEnd..buffer.length || end !in submittedEnd..buffer.length) return@edit false
            val value = text.toString()
            val enter = value == "\n" || value == "\r\n"
            if (duplicate("commit", if (enter) "\n" else value)) return@edit true
            val screened = if (enter) ImeCommit(value, false) else screenImeCommit(value)
            if (screened.multiline) {
                holdPaste(screened.text)
                return@edit true
            }
            removeComposingSpans(buffer)
            composingOriginal = ""
            val left = boundaryBefore(buffer, minOf(start, end))
            val right = boundaryAfter(buffer, maxOf(start, end))
            Selection.setSelection(buffer, left, right)
            if (enter) {
                buffer.delete(left, right)
                reconcile()
                submitLine()
                true
            } else commitReplacement(screened.text, newCursorPosition)
        }

        override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean =
            delete(beforeLength, afterLength, false)
        override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean =
            delete(beforeLength, afterLength, true)

        private fun delete(before: Int, after: Int, points: Boolean): Boolean = edit {
            if (before < 0 || after < 0) return@edit false
            if (before == 0 && after == 0) return@edit true
            val key = when {
                before == 1 && after == 0 -> "backspace"
                before == 0 && after == 1 -> "delete"
                else -> null
            }
            val chord = key?.let { softKeyChord(it, keyLatches(), isComposing()) }
            if (chord != null) { sendKey(chord); return@edit true }
            val left = minOf(Selection.getSelectionStart(buffer), Selection.getSelectionEnd(buffer))
            val right = maxOf(Selection.getSelectionStart(buffer), Selection.getSelectionEnd(buffer))
            val availableBefore = if (points) Character.codePointCount(buffer, submittedEnd, left) else left - submittedEnd
            val availableAfter = if (points) Character.codePointCount(buffer, right, buffer.length) else buffer.length - right
            val start = if (points) Character.offsetByCodePoints(buffer, left, -minOf(before, availableBefore))
                else boundaryBefore(buffer, left - minOf(before, availableBefore))
            val end = if (points) Character.offsetByCodePoints(buffer, right, minOf(after, availableAfter))
                else boundaryAfter(buffer, right + minOf(after, availableAfter))
            // Delete around, not through, selection. Unlike Base's terminal-
            // unsuitable implementation, a composing span is locally editable too.
            buffer.delete(right, end)
            buffer.delete(start, left)
            normalizeSelection()
            reconcile((before - availableBefore).coerceAtLeast(0), (after - availableAfter).coerceAtLeast(0))
            if (getComposingSpanStart(buffer) < 0) composingOriginal = ""
            true
        }

        override fun sendKeyEvent(event: KeyEvent): Boolean {
            if (!live()) return false
            cancelHerdr()
            return handleKey(event)
        }
        override fun performEditorAction(editorAction: Int): Boolean = edit {
            if (!duplicate("action", "\n")) {
                val chord = softKeyChord("enter", keyLatches(), isComposing())
                if (chord != null) sendKey(chord) else submitLine()
            }
            true
        }
        override fun closeConnection() {
            discard()
            if (connection === this) connection = null
            super.closeConnection()
        }
    }
}
