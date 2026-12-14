package io.github.zerodice0.beardr.ui

import android.app.Activity
import androidx.compose.runtime.*
import io.github.zerodice0.beardr.GraphicsResult
import io.github.zerodice0.beardr.copyTerminalText
import io.github.zerodice0.beardr.TerminalInputView
import io.github.zerodice0.beardr.TerminalLink
import io.github.zerodice0.beardr.TerminalMouseTarget
import io.github.zerodice0.beardr.TerminalSurface
import io.github.zerodice0.beardr.connection.GRAPHICS_IDLE
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.GraphicsFrame
import io.github.zerodice0.beardr.connection.GraphicsGeometry
import kotlin.math.roundToInt
import io.github.zerodice0.beardr.connection.PaneChallenge
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.TerminalConnection

/** Owns the native renderer and editor independently of Compose's layout and hierarchy. */
internal class TerminalScreen(private val activity: Activity, private val record: (String) -> Unit,
    private val setFont: (Int) -> Unit, private val onLink: (TerminalLink) -> Unit,
    private val switchRoute: () -> Boolean, private val onDisplayChanged: () -> Unit) : WorkbenchTerminal {
    private companion object { val runningMouseMode = MouseMode() }
    override val mouseMode = runningMouseMode
    private lateinit var surface: TerminalSurface
    override lateinit var input: TerminalInputView
        private set
    private var active = true
    private var open = false
    private var paused = true
    var displayed = false
        private set
    val connected get() = connection.connected
    val awaitingSurface get() = !::input.isInitialized || !input.isAttachedToWindow || grid.first <= 0 || grid.second <= 0

    private fun updateDisplayed(value: Boolean) {
        if (value == displayed) return
        displayed = value
        onDisplayChanged()
    }

    // A new token for each attach attempt, even when the pane has not changed.
    class AttachAttempt(val pane: Pane)
    var attachAttempt by mutableStateOf<AttachAttempt?>(null)
        private set
    override var status by mutableStateOf(TerminalStatus("ws_connecting", "연결 중", false))
        private set
    override var inputReady by mutableStateOf(false)
        private set
    var canAttachImage by mutableStateOf(false)
        private set
    override var grid by mutableStateOf(0 to 0)
        private set
    override var gridFont by mutableStateOf<Int?>(null)
        private set
    override var pinchFont by mutableStateOf<Int?>(null)
        private set
    override var scrolledBack by mutableStateOf(false)
        private set
    var graphicsMessage by mutableStateOf(GRAPHICS_IDLE)
        private set
    private val connection = TerminalConnection(object : TerminalConnection.Listener {
        override fun attaching(pane: Pane) { attachAttempt = AttachAttempt(pane) }

        override fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) =
            surface.receive(generation, bytes, snapshot, consume)

        override fun status(code: String, guidance: String, retry: Boolean) {
            if (code == "PI_REPLY_NOT_FOUND") {
                input.keyNotice(guidance)
                return
            }
            if (retry || code in setOf("unauthenticated", "device_key_unavailable")) {
                inputReady = false; canAttachImage = false
                input.setImeReady(false)
            }
            this@TerminalScreen.status = TerminalStatus(code.lowercase(), guidance, retry)
            record(code)
        }

        override fun inputReady(canAttachImage: Boolean) {
            this@TerminalScreen.inputReady = true
            this@TerminalScreen.canAttachImage = canAttachImage
            input.setImeReady(active)
        }

        override fun scrollOffset(offset: Long) {
            scrolledBack = offset > 0
            if (::surface.isInitialized) {
                if (surface.graphicsScroll != offset) input.clearSelection()
                surface.graphicsScroll = offset
            }
        }
        override fun clearGraphics(epoch: Long) { if (::surface.isInitialized) surface.clearGraphics(epoch) }
        override fun renderGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit) =
            surface.receiveGraphics(epoch, frame, consumed)
        override fun graphicsStatus(message: String) { graphicsMessage = message }
        override fun pngDecoder() = if (::surface.isInitialized) surface.pngDecoder else null

        override fun disconnected() { updateDisplayed(false) }
        override fun switchRoute() = this@TerminalScreen.switchRoute()

        override fun invalidated(generation: Int) {
            updateDisplayed(false)
            attachAttempt = null
            scrolledBack = false
            inputReady = false
            canAttachImage = false
            surface.generation = generation
            surface.graphicsScroll = 0
            input.setImeReady(false)
            input.closeEditor(hideKeyboard = active)
        }
    })

    fun open(gateway: Gateway, pane: Pane, viewed: () -> Unit, initialFailure: ((String, String) -> Unit)?,
        focus: Boolean, ticket: PaneChallenge? = null, observerOnly: Boolean = false) {
        if (!::input.isInitialized) {
            surface = TerminalSurface(activity, { result, font, imeTargetReady ->
                input.cellSize = result.copyOfRange(2, 4)
                grid = result[0] to result[1]
                gridFont = font
                val density = activity.resources.displayMetrics.density
                connection.graphicsResize(GraphicsGeometry(result[0], result[1],
                    (result[2] / density).roundToInt().coerceIn(1, 256), (result[3] / density).roundToInt().coerceIn(1, 256)))
                connection.resize(result[0], result[1], imeTargetReady)
            }, { input.cursorChanged() }, { event ->
                record(event)
                if (event == "NATIVE_RENDER_ERROR") {
                    connection.rendererFailed()
                    updateDisplayed(false)
                    status = TerminalStatus(event.lowercase(), "네이티브 렌더러가 화면을 그리지 못했습니다.", true)
                }
            }, connection::rendererContextLost)
            input = TerminalInputView(activity, surface,
                { if (active && inputReady) connection.text(it) },
                { if (active && inputReady) connection.keys(it) },
                { steps, column, row -> if (active && inputReady) connection.scroll(steps, column, row) },
                { pinchFont = it }, setFont, { if (active) connection.interact() }, { if (active) onLink(it) },
                mouseTarget = { cellWidth, cellHeight ->
                    TerminalMouseTarget(grid.first, grid.second, cellWidth, cellHeight, active && inputReady,
                        connection.mouseScrollRevisionAtBottom)
                }, mouseMode = { mouseMode.enabled }) {
                copyTerminalText(activity, it)
            }
            input.setImeReady(false)
        }
        input.cancelMouseDrag()
        open = true
        status = TerminalStatus("ws_connecting", "연결 중", false)
        connection.select(gateway, pane, {
            viewed()
            updateDisplayed(connection.canDisplaySnapshot)
        }, initialFailure, focus, ticket, observerOnly)
        // The next AndroidView layout reports the grid before any first attach.
        if (input.isAttachedToWindow) connection.start()
    }

    override fun font(size: Int) { if (::surface.isInitialized) surface.setTerminalFontSize(size) }
    fun graphicsEnabled(enabled: Boolean) = connection.graphicsEnabled(active && enabled)

    fun setActive(value: Boolean, images: Boolean) {
        active = value
        if (open) {
            input.setImeReady(active && inputReady)
            if (!active) input.closeEditor()
        }
        graphicsEnabled(images)
    }

    fun closeEditor() { if (open) input.closeEditor() }
    fun focusPane() = connection.focusPane()
    suspend fun awaitPaneSignature() = connection.awaitPaneSignature()

    override fun retry() = connection.retry()
    override fun takeOver() = connection.retry(takeOver = true)
    fun imageTarget() = connection.imageTarget()
    fun supportsVideo() = connection.supportsVideo()
    override fun supportsPiReply() = connection.supportsPiReply()
    override fun scrollPiReply() {
        input.keyNotice(null)
        connection.scrollPiReply()
    }
    override fun scrollBottom() = connection.scrollBottom()
    override fun scrollTo(offset: Long) = connection.scrollTo(offset)
    fun foreground() { connection.setForeground(true) }
    fun background() { connection.setForeground(false) }

    fun close() {
        connection.clear()
        open = false
    }

    fun destroy() { close(); connection.destroy() }

    fun pause() {
        paused = true
        connection.setRendererReady(false)
        if (open) surface.onPause()
    }

    fun configurationChanged() { if (open) surface.configurationChanged() }

    fun resume() {
        if (paused && open) surface.onResume()
        paused = false
        connection.setRendererReady(true)
    }
}
