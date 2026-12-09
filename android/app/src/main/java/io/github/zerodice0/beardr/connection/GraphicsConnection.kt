package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.GraphicsResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import org.json.JSONObject
import java.util.UUID

internal const val GRAPHICS_IDLE = "pane에 연결하면 인라인 이미지를 표시합니다."
internal const val GRAPHICS_DISABLED = "이 기능을 끈 동안 pi에서는 PI_IMAGE_PROTOCOL=none으로 이미지 전송을 끌 수 있습니다."
private const val ZLIB_CAPABILITY = "graphics-zlib"

/** Shares the terminal's lifecycle, not its socket or flow control. State is owned by Main. */
internal class GraphicsConnection(private val scope: CoroutineScope, private val clear: (Long) -> Unit,
    private val render: (Long, GraphicsFrame, (GraphicsResult?) -> Unit) -> Unit, private val status: (String) -> Unit) {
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
            try {
                socket = selection.gateway.graphics(object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) { scope.launch {
                        if (ticket != epoch || socket !== webSocket) return@launch
                        val grid = geometry ?: return@launch
                        val attach = JSONObject().put("type", "graphics-attach").put("hostId", selection.pane.host)
                            .put("terminalId", selection.pane.terminal).put("viewerId", selection.viewer)
                            .put("geometry", grid.json())
                        if (zlib) attach.put("assetCompression", "zlib")
                        if (webSocket.send(attach.toString())) sent = grid
                    } }

                    override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                        val frame = if (bytes.size <= GraphicsFrame.MAX_BYTES) {
                            runCatching { GraphicsFrame.parse(bytes.toByteArray(), zlib) }.getOrNull()
                        } else null
                        scope.launch {
                            if (ticket != epoch || socket !== webSocket) return@launch
                            if (frame == null) { reopen(); return@launch }
                            val live = frame.placements.mapTo(frame.retained.toMutableSet()) { it.id }
                            retried.retainAll(live)
                            render(ticket, frame) { result -> scope.launch consumption@{
                                if (ticket != epoch || socket !== webSocket) return@consumption
                                if (result == null) { reopen(); return@consumption }
                                retried.removeAll(result.loaded)
                                if (retried.addAll(result.retry)) { reopen(); return@consumption }
                                backoff = 250L
                                val requested = sent
                                status(when {
                                    !frame.visible -> "선택한 pane이 herdr에서 표시 중인 탭에 없어 이미지가 보이지 않습니다. 필요하면 herdr에서 해당 탭을 열어 주세요."
                                    result.missing -> "메모리 한도 또는 이미지 형식 때문에 일부 이미지를 표시할 수 없습니다."
                                    requested != null && (frame.scene.cols < requested.cols || frame.scene.rows < requested.rows) ->
                                        "herdr의 pane 표시 영역을 벗어난 이미지는 잘릴 수 있습니다."
                                    else -> ""
                                })
                                webSocket.send("""{"type":"graphics-ack"}""")
                            } }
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
}
