package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.GraphicsResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** Connection state runs on Main. The renderer acknowledges output after consuming it. */
internal class TerminalConnection(private val listener: Listener) {
    interface Listener {
        fun invalidated(generation: Int)
        fun disconnected() {}
        fun switchRoute(): Boolean = false
        fun attaching(pane: Pane)
        fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit)
        fun status(code: String, guidance: String, retry: Boolean)
        fun inputReady(canAttachImage: Boolean)
        fun scrollOffset(offset: Long)
        fun clearGraphics(epoch: Long)
        fun renderGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit)
        fun graphicsStatus(message: String)
        /** Decoder that runs ahead of the renderer, or null when there is none (no surface yet). */
        fun pngDecoder(): PngDecoder? = null
    }

    private data class Target(val gateway: Gateway, val pane: Pane, val viewed: () -> Unit,
        val restoreFailed: ((String, String) -> Unit)?, var observerOnly: Boolean, var opened: Boolean = false)
    private data class OpenRequest(val takeOver: Boolean = false, val focus: Boolean = true,
        val ticket: PaneChallenge? = null)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val graphics = GraphicsConnection(scope, listener::clearGraphics, listener::renderGraphics, listener::graphicsStatus,
        decoder = listener::pngDecoder)
    private var target: Target? = null
    // Keep the open intent pending while the surface is not ready.
    private var requestedOpen: OpenRequest? = null
    private var restorePending = false
    private var rePairRequired = false
    private var attaching: Job? = null
    private var openingTicket: PaneChallenge? = null
    private var resizing: Job? = null
    private var readingScroll: Job? = null
    private var atBottom = false
    private var scrollRevision = 0L
    val mouseScrollRevisionAtBottom: Long? get() = scrollRevision.takeIf { atBottom }
    private var session: Gateway.Session? = null
    private class SnapshotRecovery(val takeOver: Boolean, val released: Deferred<Boolean>, var failed: Boolean = false)
    private var snapshotRecovery: SnapshotRecovery? = null
    private var size: Pair<Int, Int>? = null
    private var generation = 0
    private var visible = false
    private var rendererReady = false
    private var rendererFailed = false
    val connected get() = session?.isClosed() == false
    val canDisplaySnapshot get() = connected && !rendererFailed

    fun select(gateway: Gateway, pane: Pane, viewed: () -> Unit, restoreFailed: ((String, String) -> Unit)?,
        focus: Boolean = true, ticket: PaneChallenge? = null, observerOnly: Boolean = false) {
        if (target != null) detach()
        // Keep this selection read-only across reconnects until the gateway grants input.
        target = Target(gateway, pane, viewed, restoreFailed, observerOnly)
        requestedOpen = OpenRequest(focus = focus, ticket = ticket)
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

    fun resize(cols: Int, rows: Int, imeTargetReady: Boolean = false) {
        if (cols <= 0 || rows <= 0) return
        val next = cols to rows
        val changed = next != size
        size = next
        // A newly mounted surface can report the same grid as the previous connection.
        if (start() || !changed) return
        val attached = session ?: return
        // A grid measured from the target IME inset is final. Unknown sizes still settle.
        resizing?.cancel()
        resizing = scope.launch {
            if (!imeTargetReady) delay(150)
            if (session === attached) attached.resize(cols, rows)
        }
    }

    fun rendererFailed() {
        rendererFailed = true
        discardPendingChallenge()
        graphics.detach()
    }

    private fun discardPendingChallenge() {
        requestedOpen?.ticket?.let { target?.gateway?.discardPaneChallenge(it) }
        requestedOpen = requestedOpen?.copy(ticket = null)
    }

    fun graphicsEnabled(value: Boolean) = graphics.enabled(value)
    fun graphicsResize(geometry: GraphicsGeometry) = graphics.resize(geometry)
    fun rendererContextLost(terminalLost: Boolean) {
        val attached = session
        if (terminalLost && attached != null && !attached.isClosed()) {
            // Deltas cannot restore a new terminal. Wait for the gateway to release this subscription
            // before joining again with the same input-ownership intent.
            val recovery = SnapshotRecovery(attached.takeOver, attached.releaseForSnapshot())
            detach()
            snapshotRecovery = recovery
            start()
        } else {
            graphics.contextLost()
        }
    }
    fun interact() = graphics.interact()

    fun text(text: String) { interact(); session?.text(text) }
    fun keys(key: String) { interact(); session?.keys(key) }
    fun scroll(steps: Int, col: Int, row: Int) {
        val (cols, rows) = size ?: return
        val attached = session ?: return
        atBottom = false
        scrollRevision++
        attached.scroll(steps, col.coerceIn(0, cols - 1), row.coerceIn(0, rows - 1))
        refreshScroll()
    }

    fun supportsPiReply() = target?.gateway?.supports("pi-reply") == true
    fun scrollPiReply() {
        val attached = session ?: return
        if (!supportsPiReply()) return
        atBottom = false
        attached.scrollPiReply(++scrollRevision)
        refreshScroll()
    }

    fun scrollBottom() { session?.scrollBottom(scrollRevision) }

    /** Moves the viewport to a searched row. Only the writer can scroll; an observer ignores this. */
    fun scrollTo(offset: Long) {
        val attached = session ?: return
        atBottom = false
        scrollRevision++
        attached.scrollTo(offset, scrollRevision)
    }

    private fun refreshScroll() {
        if (readingScroll?.isActive == true) return
        val attached = session ?: return
        readingScroll = scope.launch {
            // The wheel response acknowledges a write; herdr still has to render its viewport.
            delay(110)
            if (session === attached) attached.scrollPosition(scrollRevision)
        }
    }

    fun focusPane() {
        val attached = session
        if (attached != null && !attached.isClosed()) {
            attached.focusPane()
            return
        }
        if (rePairRequired) return
        if (attached != null) detach()
        requestedOpen = (requestedOpen ?: OpenRequest()).copy(focus = true)
        start()
    }

    fun retry(takeOver: Boolean = false) {
        detach()
        requestedOpen = OpenRequest(takeOver)
        start()
    }

    fun imageTarget(): (suspend (AttachmentUpload, (Long, Long) -> Unit) -> Boolean)? {
        val selected = target ?: return null
        val attached = session?.takeIf { it.imageToken() != null } ?: return null
        return { upload, progress -> selected.gateway.attachImage(selected.pane, attached, upload, progress) }
    }

    fun supportsVideo() = target?.gateway?.supports(Gateway.VIDEO_CAPABILITY) == true

    // Without a ticket, the WS must sign a challenge first. Let it sign the upgrade
    // too before the automatic pi read competes for the same key. Never wait for PTY.
    suspend fun awaitPaneSignature() {
        if (openingTicket != null) return
        val attempt = generation
        withTimeoutOrNull(GATEWAY_CALL_TIMEOUT_MS) {
            attaching?.join()
            if (attempt == generation) session?.awaitSignature()
        }
    }

    fun start(): Boolean {
        val recovery = snapshotRecovery
        if (!visible || !rendererReady || rePairRequired || session != null || attaching?.isActive == true || recovery?.failed == true) return false
        if (size == null) return false
        val selection = target ?: return false
        val ticket = generation
        listener.attaching(selection.pane)
        listener.status("ws_connecting", "연결 중", false)
        attaching = scope.launch {
            try {
                if (recovery != null) {
                    if (!recovery.released.await()) {
                        recovery.failed = true
                        listener.status("ws_snapshot_release", "이전 터미널 연결의 종료를 확인하지 못했습니다.", true)
                        return@launch
                    }
                    if (!rendererReady) return@launch
                    snapshotRecovery = null
                }
                if (selection.opened) selection.gateway.refreshCapabilities()
                val (cols, rows) = size ?: return@launch
                val request = requestedOpen
                requestedOpen = null
                val takeOver = recovery?.takeOver ?: request?.takeOver ?: false
                openingTicket = request?.ticket?.let(selection.gateway::readyPaneChallenge)
                session = selection.gateway.attach(selection.pane, cols, rows, object : Gateway.Session.Callbacks {
                    override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
                        listener.output(ticket, bytes, snapshot) {
                            consume()
                            scope.launch {
                                if (ticket != generation) return@launch
                                if (snapshot) {
                                    restorePending = false
                                    selection.gateway.canSwitchSocket = true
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
                            if (takeOver) selection.observerOnly = false
                            listener.inputReady(canAttachImage)
                            refreshScroll()
                        }
                    }
                    override fun scrollOffset(offset: Long, revision: Long) {
                        scope.launch {
                            // A reply to a query queued before a wheel cannot confirm its resulting position.
                            if (ticket != generation || revision != scrollRevision) return@launch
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
                }, takeOver = takeOver, focus = request?.focus == true,
                    ticket = openingTicket, observerOnly = selection.observerOnly)
                selection.opened = true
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
        listener.disconnected()
        target?.gateway?.discardPaneChallenge()
        openingTicket = null
        graphics.detach()
        val fallback = target?.restoreFailed.takeIf { restorePending }
        restorePending = false
        rePairRequired = code == "unauthenticated" || code == "device_key_unavailable"
        if (code in setOf("lan_connection_failed", "lan_tls_failed", "TLS_WS", "WS_CONNECT") &&
            target?.gateway?.canSwitchSocket == true && listener.switchRoute()) return
        if (fallback != null && code != "attach_busy" && code != "app_auth_unavailable") fallback(code, guidance)
        else listener.status(code, guidance, !rePairRequired)
    }

    private fun detach() {
        discardPendingChallenge()
        openingTicket?.let { target?.gateway?.discardPaneChallenge(it) }
        openingTicket = null
        generation++
        attaching?.cancel(); attaching = null
        snapshotRecovery = null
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
        requestedOpen = null
        graphics.clearTarget()
        restorePending = false
    }

    fun destroy() { clear(); scope.cancel() }
}
