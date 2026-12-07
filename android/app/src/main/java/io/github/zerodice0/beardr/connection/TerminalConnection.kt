package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.GraphicsResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Connection state runs on Main. The renderer acknowledges output after consuming it. */
internal class TerminalConnection(private val listener: Listener) {
    interface Listener {
        fun invalidated(generation: Int)
        fun attaching(pane: Pane)
        fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit)
        fun status(code: String, guidance: String, retry: Boolean)
        fun inputReady(canAttachImage: Boolean)
        fun scrollOffset(offset: Long)
        fun clearGraphics(epoch: Long)
        fun renderGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit)
        fun graphicsStatus(message: String)
    }

    private data class Target(val gateway: Gateway, val pane: Pane, val viewed: () -> Unit,
        val restoreFailed: ((String, String) -> Unit)?)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val graphics = GraphicsConnection(scope, listener::clearGraphics, listener::renderGraphics, listener::graphicsStatus)
    private var target: Target? = null
    private var restorePending = false
    private var rePairRequired = false
    private var attaching: Job? = null
    private var resizing: Job? = null
    private var readingScroll: Job? = null
    private var atBottom = false
    private var session: Gateway.Session? = null
    private var size: Pair<Int, Int>? = null
    private var generation = 0
    private var visible = false
    private var rendererReady = false
    private var rendererFailed = false

    fun select(gateway: Gateway, pane: Pane, viewed: () -> Unit, restoreFailed: ((String, String) -> Unit)?) {
        if (target != null) detach()
        target = Target(gateway, pane, viewed, restoreFailed)
        graphics.select(gateway, pane)
        rePairRequired = false
        restorePending = restoreFailed != null
    }

    fun setForeground(value: Boolean) {
        if (value == visible) return
        visible = value
        if (value) { interact(); start() } else if (target != null) detach()
    }

    fun setRendererReady(value: Boolean) {
        rendererReady = value
        if (value) start()
    }

    fun resize(cols: Int, rows: Int) {
        if (cols <= 0 || rows <= 0) return
        val next = cols to rows
        val changed = next != size
        size = next
        // A newly mounted surface can report the same grid as the previous connection.
        if (start() || !changed) return
        val attached = session ?: return
        // Keep the editor viewport responsive while coalescing IME-driven PTY resizes.
        resizing?.cancel()
        resizing = scope.launch {
            delay(150)
            if (session === attached) attached.resize(cols, rows)
        }
    }

    fun rendererFailed() {
        rendererFailed = true
        graphics.detach()
    }

    fun graphicsEnabled(value: Boolean) = graphics.enabled(value)
    fun graphicsResize(geometry: GraphicsGeometry) = graphics.resize(geometry)
    fun rendererContextLost(terminalLost: Boolean) {
        if (terminalLost && (session != null || attaching?.isActive == true)) {
            // An attach begins with a complete snapshot; deltas alone cannot restore a new terminal.
            retry()
        } else {
            graphics.contextLost()
        }
    }
    fun interact() = graphics.interact()

    fun text(text: String) { interact(); session?.text(text) }
    fun keys(key: String) { interact(); session?.keys(key) }
    fun scroll(steps: Int, col: Int, row: Int) {
        val (cols, rows) = size ?: return
        if (cols > 0 && rows > 0) session?.scroll(steps, col.coerceIn(0, cols - 1), row.coerceIn(0, rows - 1))
        atBottom = false
        refreshScroll()
    }

    fun scrollBottom() { session?.scrollBottom() }

    private fun refreshScroll() {
        if (readingScroll?.isActive == true) return
        val attached = session ?: return
        readingScroll = scope.launch {
            // The wheel response acknowledges a write; herdr still has to render its viewport.
            delay(110)
            if (session === attached) attached.scrollPosition()
        }
    }

    fun retry(takeOver: Boolean = false) { detach(); start(takeOver) }

    fun imageTarget(): (suspend (ByteArray) -> Boolean)? {
        val selected = target ?: return null
        val attached = session?.takeIf { it.imageToken() != null } ?: return null
        return { bytes -> selected.gateway.attachImage(selected.pane, attached, bytes) }
    }

    fun start(takeOver: Boolean = false): Boolean {
        if (!visible || !rendererReady || rePairRequired || session != null || attaching?.isActive == true) return false
        val (cols, rows) = size ?: return false
        val selection = target ?: return false
        val ticket = generation
        listener.attaching(selection.pane)
        listener.status("ws_connecting", "연결 중", false)
        attaching = scope.launch {
            try {
                session = selection.gateway.attach(selection.pane, cols, rows, object : Gateway.Session.Callbacks {
                    override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
                        listener.output(ticket, bytes, snapshot) {
                            consume()
                            scope.launch {
                                if (ticket != generation) return@launch
                                if (snapshot) {
                                    restorePending = false
                                    selection.viewed()
                                    if (!rendererFailed) graphics.attached()
                                }
                                if (!atBottom) refreshScroll()
                            }
                        }
                    }
                    override fun inputReady(canAttachImage: Boolean) {
                        scope.launch {
                            if (ticket != generation) return@launch
                            listener.inputReady(canAttachImage)
                            refreshScroll()
                        }
                    }
                    override fun scrollOffset(offset: Long) {
                        scope.launch {
                            if (ticket != generation) return@launch
                            atBottom = offset == 0L
                            listener.scrollOffset(offset)
                        }
                    }
                    override fun status(code: String, guidance: String) {
                        scope.launch { if (ticket == generation) listener.status(code, guidance, false) }
                    }
                    override fun ended(code: String, guidance: String) {
                        scope.launch { if (ticket == generation) failed(code, guidance) }
                    }
                }, takeOver = takeOver)
                size?.let { (w, h) -> session?.resize(w, h) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: GatewayFailure) {
                failed(failure.code, failure.guidance)
            } catch (_: Exception) {
                failed("ws_connect", "웹소켓에 연결하지 못했습니다.")
            }
        }
        return true
    }

    private fun failed(code: String, guidance: String) {
        graphics.detach()
        val fallback = target?.restoreFailed.takeIf { restorePending }
        restorePending = false
        rePairRequired = code == "unauthenticated" || code == "device_key_unavailable"
        if (fallback != null && code != "attach_busy" && code != "app_auth_unavailable") fallback(code, guidance)
        else listener.status(code, guidance, !rePairRequired)
    }

    private fun detach() {
        generation++
        attaching?.cancel(); attaching = null
        resizing?.cancel(); resizing = null
        readingScroll?.cancel(); readingScroll = null
        atBottom = false
        graphics.detach()
        session?.disconnect(); session = null
        listener.invalidated(generation)
    }

    fun clear() {
        if (target != null) detach()
        target = null
        graphics.clearTarget()
        restorePending = false
    }

    fun destroy() { clear(); scope.cancel() }
}
