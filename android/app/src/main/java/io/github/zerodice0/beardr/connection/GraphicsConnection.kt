package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.GraphicsResult
import kotlinx.coroutines.CancellationException
import kotlin.coroutines.resume
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import org.json.JSONObject
import java.util.UUID

internal const val GRAPHICS_IDLE = "pane에 연결하면 인라인 이미지를 표시합니다."
internal const val GRAPHICS_DISABLED = "이 기능을 끈 동안 pi에서는 PI_IMAGE_PROTOCOL=none으로 이미지 전송을 끌 수 있습니다."
private const val ZLIB_CAPABILITY = "graphics-zlib"
internal const val GRAPHICS_WINDOW_CAPABILITY = "graphics-window"

/** Shares the terminal's lifecycle, not its socket or flow control. State is owned by Main. */
internal class GraphicsConnection(private val scope: CoroutineScope, private val clear: (Long) -> Unit,
    private val render: (Long, GraphicsFrame, (GraphicsResult?) -> Unit) -> Unit, private val status: (String) -> Unit,
    private val parse: ((ByteString, Boolean) -> GraphicsFrame)? = null,
    private val onPacketQueued: (() -> Unit)? = null,
    private val decoder: () -> PngDecoder? = { null }) {
    private fun parseFrame(bytes: ByteString, zlib: Boolean, onReader: Boolean): GraphicsFrame? =
        parse?.invoke(bytes, zlib) ?: GraphicsFrame.parse(bytes.toByteArray(), zlib, decoder(), onReader)
    /** Owns a parsed frame until exactly one party takes it, so no path can drop it unreleased. */
    private class Handoff(frame: Result<GraphicsFrame>?) {
        private val slot = java.util.concurrent.atomic.AtomicReference(frame)
        fun take(): Result<GraphicsFrame>? = slot.getAndSet(null)
        fun discard() { take()?.getOrNull()?.release() }
    }
    private data class Target(val gateway: Gateway, val pane: Pane, val viewer: String = UUID.randomUUID().toString())
    private var target: Target? = null
    private var epoch = 0L
    private var enabled = true
    private var attached = false
    private var replaced = false
    private var geometry: GraphicsGeometry? = null
    private var sent: GraphicsGeometry? = null
    private var socket: WebSocket? = null
    private var connecting: Job? = null
    private var inbox: GraphicsInbox? = null
    private var consuming: Job? = null
    private val decodeLock = Mutex()
    private var resizing: Job? = null
    private var backoff = 250L
    private val retried = hashSetOf<String>()

    fun select(gateway: Gateway, pane: Pane) {
        detach()
        target = Target(gateway, pane)
        replaced = false
    }

    fun enabled(value: Boolean) {
        if (enabled == value) return
        enabled = value
        if (!value) {
            target = target?.let { Target(it.gateway, it.pane) }
            replaced = false
            stop()
        }
        refresh()
    }

    fun attached() { attached = true; refresh() }

    fun detach() {
        attached = false
        stop()
        backoff = 250L
        status(if (enabled) GRAPHICS_IDLE else GRAPHICS_DISABLED)
    }

    fun clearTarget() { detach(); target = null; replaced = false }

    fun interact() {
        if (!replaced) return
        replaced = false
        refresh()
    }

    fun contextLost() {
        stop()
        refresh()
    }

    fun resize(value: GraphicsGeometry) {
        if (value == geometry) return
        geometry = value
        refresh()
        if (sent == null) return
        resizing?.cancel()
        resizing = scope.launch {
            delay(120)
            val ws = socket ?: return@launch
            val next = geometry ?: return@launch
            if (sent == next) return@launch
            if (ws.send(JSONObject().put("type", "graphics-resize").put("geometry", next.json()).toString())) sent = next
        }
    }

    private fun refresh() {
        if (!enabled) { status(GRAPHICS_DISABLED); return }
        if (!attached || geometry == null) { status(GRAPHICS_IDLE); return }
        if (replaced || socket != null || connecting?.isActive == true) return
        status("인라인 이미지 연결 중")
        open(0)
    }

    private fun stop(clearRetryHistory: Boolean = true) {
        epoch++
        connecting?.cancel(); connecting = null
        resizing?.cancel(); resizing = null
        inbox?.close(); inbox = null
        consuming?.cancel(); consuming = null
        socket?.close(1000, null); socket = null
        sent = null
        if (clearRetryHistory) retried.clear()
        clear(epoch)
    }

    private fun reopen(code: Int? = null, failure: GatewayFailure? = null, reason: String? = null) {
        stop(clearRetryHistory = false)
        if (code == 4001) {
            replaced = true
            status("다른 창이나 기기에서 인라인 이미지를 사용 중입니다. 이 창을 다시 보거나 터미널을 조작하면 자동으로 가져옵니다.")
            return
        }
        if (target?.gateway?.isLan == true && code == 1001 && reason == "gateway-stopping") {
            attached = false
            status("LAN 연결이 종료됐습니다. PC의 herdr에서 beardr: Phone setup을 열어 LAN을 다시 켜세요.")
            return
        }
        if (failure?.code in setOf("unauthenticated", "device_key_unavailable", "app_auth_unsupported",
                "tls_pin_mismatch", "lan_tls_failed")) {
            attached = false
            status(requireNotNull(failure).guidance)
            return
        }
        status(if (failure?.code in setOf("app_auth_unavailable", "app_nonce_invalid", "app_clock_skew",
                "app_rate_limited", "identity_rate_limited", "rate_limited", "invalid_app_request",
                "invalid_device_key", "app_body_digest_mismatch")) requireNotNull(failure).guidance
            else "인라인 이미지에 다시 연결하는 중입니다. 화면 글자는 계속 볼 수 있습니다.")
        val retryAfter = failure?.retryAfterSeconds?.coerceAtMost(Long.MAX_VALUE / 1_000)?.times(1_000) ?: 0L
        open(maxOf(backoff, retryAfter))
        backoff = (backoff * 2).coerceAtMost(8000)
    }

    private fun open(wait: Long) {
        val selection = target ?: return
        val ticket = epoch
        connecting = scope.launch {
            delay(wait)
            val zlib = selection.gateway.supports(ZLIB_CAPABILITY)
            val window = selection.gateway.supports(GRAPHICS_WINDOW_CAPABILITY)
            val incoming = GraphicsInbox(window)
            inbox = incoming
            try {
                socket = selection.gateway.graphics(object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) { scope.launch {
                        if (ticket != epoch || socket !== webSocket) return@launch
                        val grid = geometry ?: return@launch
                        val attach = JSONObject().put("type", "graphics-attach").put("hostId", selection.pane.host)
                            .put("terminalId", selection.pane.terminal).put("viewerId", selection.viewer)
                            .put("geometry", grid.json())
                        if (zlib) attach.put("assetCompression", "zlib")
                        if (window) attach.put("packetWindow", true)
                        if (webSocket.send(attach.toString())) sent = grid
                    } }

                    override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                        when (incoming.offer(bytes)) {
                            GraphicsInbox.Offer.START -> {
                                val head = incoming.next() ?: return
                                // Leave expensive inflates and contention with a previous socket to consume().
                                val decoded = if (decodeLock.tryLock()) {
                                    try {
                                        parseFrame(head, zlib, onReader = true)?.let { Result.success(it) }
                                    } catch (failure: Throwable) {
                                        Result.failure(failure)
                                    } finally { decodeLock.unlock() }
                                } else null
                                val handoff = Handoff(decoded)
                                // A scope cancelled before the coroutine starts never runs its body, so the
                                // completion handler is the one place that always sees the frame left over.
                                scope.launch {
                                    if (ticket != epoch || socket !== webSocket) return@launch
                                    consuming = coroutineContext[Job]
                                    consume(webSocket, ticket, incoming, zlib, head, handoff.take())
                                }.invokeOnCompletion { handoff.discard() }
                            }
                            GraphicsInbox.Offer.OVERFLOW -> {
                                incoming.close()
                                scope.launch { if (ticket == epoch && socket === webSocket) reopen() }
                            }
                            GraphicsInbox.Offer.QUEUED -> onPacketQueued?.invoke() ?: Unit
                            GraphicsInbox.Offer.CLOSED -> Unit
                        }
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { scope.launch {
                        if (ticket == epoch && socket === webSocket) reopen(code, socketAuthFailure(code, reason), reason)
                    } }

                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        val failure = selection.gateway.graphicsHandshakeFailure(t, response)
                        scope.launch { if (ticket == epoch && socket === webSocket) reopen(failure = failure) }
                    }
                })
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                if (ticket == epoch) reopen()
            }
        }
    }

    private suspend fun consume(webSocket: WebSocket, ticket: Long, incoming: GraphicsInbox, zlib: Boolean,
        first: ByteString, decoded: Result<GraphicsFrame>?) {
        var head: ByteString? = first
        var ready = decoded
        try {
            while (ticket == epoch && socket === webSocket) {
                val bytes = head ?: incoming.next() ?: return
                head = null
                // Only the active packet can allocate a decoded frame. Serialize this
                // with the socket reader, even across a canceled connection.
                var produced: GraphicsFrame? = null
                val frame = try {
                    (ready ?: decodeLock.withLock {
                        withContext(Dispatchers.Default) {
                            // withContext drops its value when the caller is cancelled meanwhile, so
                            // remember the frame to release it in that case.
                            runCatching { checkNotNull(parseFrame(bytes, zlib, onReader = false)) }
                                .also { produced = it.getOrNull() }
                        }
                    }).getOrNull()
                } catch (cancelled: Throwable) {
                    produced?.release()
                    throw cancelled
                }
                ready = null
                if (frame == null) { reopen(); return }
                if (ticket != epoch || socket !== webSocket) { frame.release(); return }
                val live = frame.placements.mapTo(frame.retained.toMutableSet()) { it.id }
                retried.retainAll(live)
                // TerminalSurface has a single pending slot. Don't submit another
                // scene until the GL thread has applied this one.
                val result = suspendCancellableCoroutine<GraphicsResult?> { done ->
                    render(ticket, frame) { done.resume(it) }
                }
                if (ticket != epoch || socket !== webSocket) return
                if (result == null) { reopen(); return }
                retried.removeAll(result.loaded)
                if (retried.addAll(result.retry)) { reopen(); return }
                backoff = 250L
                val requested = sent
                status(when {
                    !frame.visible -> "선택한 pane이 herdr에서 표시 중인 탭에 없어 이미지가 보이지 않습니다. 필요하면 herdr에서 해당 탭을 열어 주세요."
                    result.missing -> "메모리 한도 또는 이미지 형식 때문에 일부 이미지를 표시할 수 없습니다."
                    requested != null && (frame.scene.cols < requested.cols || frame.scene.rows < requested.rows) ->
                        "herdr의 pane 표시 영역을 벗어난 이미지는 잘릴 수 있습니다."
                    else -> ""
                })
                // Give the inbox credit before exposing it to the sender.
                if (!incoming.consumed()) return
                if (!webSocket.send("""{"type":"graphics-ack"}""")) { reopen(); return }
            }
        } finally {
            // A pre-parsed frame never reached the loop (cancelled or superseded first).
            ready?.getOrNull()?.release()
        }
    }
}
