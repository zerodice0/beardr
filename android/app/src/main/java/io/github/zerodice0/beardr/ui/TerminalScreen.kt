package io.github.zerodice0.beardr.ui

import android.app.Activity
import androidx.compose.runtime.*
import io.github.zerodice0.beardr.TerminalInputView
import io.github.zerodice0.beardr.TerminalSurface
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.TerminalConnection

internal data class TerminalStatus(val code: String, val guidance: String, val retry: Boolean)

/** Owns the native renderer and editor independently of Compose's layout and hierarchy. */
internal class TerminalScreen(private val activity: Activity, private val record: (String) -> Unit,
    private val setFont: (Int) -> Unit) {
    private lateinit var surface: TerminalSurface
    lateinit var input: TerminalInputView
        private set
    private var open = false
    private var paused = true
    var status by mutableStateOf(TerminalStatus("ws_connecting", "연결 중", false))
        private set
    var inputReady by mutableStateOf(false)
        private set
    var canAttachImage by mutableStateOf(false)
        private set
    var grid by mutableStateOf(0 to 0)
        private set
    var gridFont by mutableStateOf<Int?>(null)
        private set
    var pinchFont by mutableStateOf<Int?>(null)
        private set
    var scrolledBack by mutableStateOf(false)
        private set
    private val connection = TerminalConnection(object : TerminalConnection.Listener {
        override fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) =
            surface.receive(generation, bytes, snapshot, consume)

        override fun status(code: String, guidance: String, retry: Boolean) {
            if (retry) { inputReady = false; canAttachImage = false }
            this@TerminalScreen.status = TerminalStatus(code.lowercase(), guidance, retry)
            record(code)
        }

        override fun inputReady(canAttachImage: Boolean) {
            this@TerminalScreen.inputReady = true
            this@TerminalScreen.canAttachImage = canAttachImage
        }

        override fun scrollOffset(offset: Long) { scrolledBack = offset > 0 }

        override fun invalidated(generation: Int) {
            scrolledBack = false
            inputReady = false
            canAttachImage = false
            surface.generation = generation
            input.closeEditor()
        }
    })

    fun open(gateway: Gateway, pane: Pane, viewed: () -> Unit, initialFailure: ((String, String) -> Unit)?) {
        if (!::input.isInitialized) {
            surface = TerminalSurface(activity, { result, font ->
                input.cellSize = result.copyOfRange(2, 4)
                grid = result[0] to result[1]
                gridFont = font
                connection.resize(result[0], result[1])
            }, { input.cursor(it) }, { event ->
                record(event)
                if (event == "NATIVE_RENDER_ERROR") {
                    status = TerminalStatus(event.lowercase(), "네이티브 렌더러가 화면을 그리지 못했습니다.", true)
                }
            })
            input = TerminalInputView(activity, surface, connection::text, connection::keys, connection::scroll,
                { pinchFont = it }, setFont)
        }
        open = true
        status = TerminalStatus("ws_connecting", "연결 중", false)
        connection.select(gateway, pane, viewed, initialFailure)
        // The next AndroidView layout reports the grid before any first attach.
        if (input.isAttachedToWindow) connection.start()
    }

    fun font(size: Int) { if (::surface.isInitialized) surface.setTerminalFontSize(size) }
    fun closeEditor() { if (open) input.closeEditor() }
    fun retry() = connection.retry()
    fun takeOver() = connection.retry(takeOver = true)
    fun imageTarget() = connection.imageTarget()
    fun scrollBottom() = connection.scrollBottom()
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
