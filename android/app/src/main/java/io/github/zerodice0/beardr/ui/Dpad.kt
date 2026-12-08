package io.github.zerodice0.beardr.ui

import android.os.Build
import android.window.OnBackInvokedDispatcher
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

internal const val DPAD_SYMBOL = "✥"
internal const val KEY_REPEAT_START_MS = 400L
internal const val KEY_REPEAT_INTERVAL_MS = 50L
private const val DEAD_ZONE_DP = 16f
private val TouchSize = 48.dp
private val CellSize = 44.dp
private val CellGap = 4.dp
internal val DpadOverlaySize = CellSize * 3 + CellGap * 2

internal enum class DpadDirection(val chord: String, val symbol: String, val label: String, val column: Int, val row: Int) {
    UP("up", "↑", "위", 1, 0),
    LEFT("left", "←", "왼쪽", 0, 1),
    RIGHT("right", "→", "오른쪽", 2, 1),
    DOWN("down", "↓", "아래", 1, 2);
}

internal fun dpadDirection(dx: Float, dy: Float, threshold: Float): DpadDirection? = when {
    dx * dx + dy * dy <= threshold * threshold -> null
    abs(dx) >= abs(dy) -> if (dx > 0) DpadDirection.RIGHT else DpadDirection.LEFT
    else -> if (dy > 0) DpadDirection.DOWN else DpadDirection.UP
}

internal class DpadGesture<T : Any>(private val scope: CoroutineScope, private val send: (T) -> Unit,
    private val tap: () -> Unit, private val feedback: (T?) -> Unit = {}) {
    private var direction: T? = null
    private var repeat: Job? = null
    private var sent = false

    fun move(next: T?) = activate(next, immediate = true)
    fun hold(next: T) = activate(next, immediate = false)

    private fun activate(next: T?, immediate: Boolean) {
        if (next == direction) return
        repeat?.cancel()
        direction = next
        feedback(next)
        if (next == null) return
        if (immediate) emit(next)
        repeat = scope.launch {
            delay(KEY_REPEAT_START_MS)
            while (true) {
                emit(next)
                delay(KEY_REPEAT_INTERVAL_MS)
            }
        }
    }

    private fun emit(next: T) {
        sent = true
        send(next)
    }

    fun finish(released: Boolean) {
        repeat?.cancel()
        if (direction != null) feedback(null)
        direction = null
        if (released && !sent) tap()
    }
}

internal enum class DpadCorner(val label: String, val column: Int, val row: Int, val default: String?) {
    TOP_LEFT("왼쪽 위", 0, 0, "esc"),
    TOP_RIGHT("오른쪽 위", 2, 0, "backspace"),
    BOTTOM_LEFT("왼쪽 아래", 0, 2, "tab"),
    BOTTOM_RIGHT("오른쪽 아래", 2, 2, null);
}

@Composable
internal fun DpadBackHandler(open: Boolean, close: () -> Unit) {
    if (Build.VERSION.SDK_INT >= 33) {
        val view = LocalView.current
        val currentClose by rememberUpdatedState(close)
        DisposableEffect(view, open) {
            val dispatcher = if (open) view.findOnBackInvokedDispatcher() else null
            val callback = android.window.OnBackInvokedCallback { currentClose() }
            // Dismiss the in-app overlay before the IME handles Back.
            dispatcher?.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_OVERLAY, callback)
            onDispose { dispatcher?.unregisterOnBackInvokedCallback(callback) }
        }
    } else {
        BackHandler(open, onBack = close)
    }
}

@Composable
internal fun DpadOverlay(corners: Map<DpadCorner, String?>, send: (String) -> Unit) {
    Box(Modifier.size(DpadOverlaySize)) {
        DpadDirection.entries.forEach { direction ->
            DpadCell(direction.column, direction.row, direction.chord, direction.symbol, direction.label, send)
        }
        DpadCell(1, 1, "enter", "Enter", "Enter", send)
        DpadCorner.entries.forEach { corner ->
            corners[corner]?.let { chord ->
                DpadCell(corner.column, corner.row, chord, if (chord == "backspace") "⌫" else chordCaption(chord),
                    specialKeyLabel(chord), send)
            }
        }
    }
}

@Composable
private fun DpadCell(column: Int, row: Int, chord: String, symbol: String, label: String, send: (String) -> Unit) {
    // Even an unsupported key owns its cell's touch and can show an explanation.
    DpadControl(Modifier.absoluteOffset((CellSize + CellGap) * column, (CellSize + CellGap) * row),
        label, enabled = true, fixed = chord, send = send, tap = { send(chord) }) { pressed, _ ->
        val shape = RoundedCornerShape(6.dp)
        Box(Modifier.size(CellSize)
            .background(if (pressed) Ink.keyPressed.copy(alpha = .82f) else Ink.key.copy(alpha = .82f), shape)
            .border(1.dp, if (pressed) Ink.mint else Ink.edge, shape), contentAlignment = Alignment.Center) {
            Copy(symbol, size = 13, color = if (chord == "clear") Ink.faint else if (pressed) Ink.mint else Ink.glyph, lines = 1)
        }
    }
}

@Composable
internal fun DpadControl(modifier: Modifier = Modifier, label: String, enabled: Boolean, expanded: Boolean? = null,
    fixed: String? = null, send: (String) -> Unit, tap: () -> Unit,
    content: @Composable (pressed: Boolean, direction: String?) -> Unit) {
    val currentSend by rememberUpdatedState(send)
    val currentTap by rememberUpdatedState(tap)
    var pressed by remember { mutableStateOf(false) }
    var direction by remember { mutableStateOf<String?>(null) }
    Box(modifier.size(if (fixed == null) TouchSize else CellSize)
        .clearAndSetSemantics {
            contentDescription = label
            role = Role.Button
            if (expanded != null) selected = expanded
            if (enabled) onClick { currentTap(); true } else disabled()
        }
        .then(if (!enabled) Modifier else Modifier.pointerInput(fixed) {
            coroutineScope {
                val scope = this
                val threshold = DEAD_ZONE_DP.dp.toPx()
                awaitEachGesture {
                    val down = awaitFirstDown()
                    // The joystick owns movement from its first contact, even inside the dead zone.
                    down.consume()
                    val gesture = DpadGesture<String>(scope, { currentSend(it) }, { currentTap() }) { direction = it }
                    var released = false
                    pressed = true
                    try {
                        fixed?.takeIf(::keyBarRepeats)?.let(gesture::hold)
                        while (true) {
                            val changes = awaitPointerEvent().changes
                            val change = changes.firstOrNull { it.id == down.id } ?: break
                            if (change.isConsumed || changes.any { it.id != down.id && it.pressed }) break
                            change.consume()
                            if (fixed != null && (change.position.x !in 0f..<size.width.toFloat() ||
                                    change.position.y !in 0f..<size.height.toFloat())) break
                            if (!change.pressed) {
                                released = true
                                break
                            }
                            if (fixed == null) {
                                val delta = change.position - down.position
                                gesture.move(dpadDirection(delta.x, delta.y, threshold)?.chord)
                            }
                        }
                    } finally {
                        pressed = false
                        gesture.finish(released)
                    }
                }
            }
        }), contentAlignment = Alignment.Center) {
        content(pressed, direction)
    }
}
