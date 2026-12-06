package dev.zerodice0.beardr.connection

import android.util.Base64
import dev.zerodice0.beardr.diagnostics.Diagnostic
import dev.zerodice0.beardr.diagnostics.Stage
import okhttp3.Call
import okhttp3.EventListener
import okhttp3.Handshake
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.UnknownHostException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SSLException

private val HEX = Regex("[a-f0-9]{64}")
private fun json(vararg values: Pair<String, Any>) = JSONObject(mapOf(*values))

class GatewayFailure(val code: String, val guidance: String) : IOException()
data class Pane(val host: String, val terminal: String, val label: String)

class Gateway(private val host: HostIdentity, private val auth: GatewayAuth) : AutoCloseable {
    private val base = host.origin.toHttpUrl()
    private val http = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
        .retryOnConnectionFailure(false).callTimeout(10, TimeUnit.SECONDS).pingInterval(15, TimeUnit.SECONDS).build()
    private val closed = AtomicBoolean()

    fun list(secret: String?, notify: (Diagnostic) -> Unit): List<Pane> {
        var stage = Stage.DNS
        try {
            if (host.fingerprint != null) throw GatewayFailure("lan_not_supported", "LAN 연결은 아직 지원하지 않습니다. 다른 경로의 QR을 사용하세요.")
            val monitor = object : EventListener() {
                fun advance(next: Stage) {
                    while (stage.ordinal < next.ordinal) {
                        notify(Diagnostic(stage))
                        stage = Stage.entries[stage.ordinal + 1]
                    }
                }
                override fun dnsEnd(call: Call, domainName: String, inetAddressList: List<InetAddress>) = advance(Stage.TCP)
                override fun connectStart(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy) = advance(Stage.TCP)
                override fun secureConnectStart(call: Call) = advance(Stage.TLS)
                override fun secureConnectEnd(call: Call, handshake: Handshake?) {
                    if (handshake != null) advance(Stage.AUTH)
                }
                override fun connectEnd(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy, protocol: Protocol?) = advance(Stage.AUTH)
            }
            val checked = http.newBuilder().eventListener(monitor).build()
            fun request(path: String, body: JSONObject? = null): Response {
                val builder = builder(path).apply { body?.let { post(it.toString().toRequestBody("application/json".toMediaType())) } }
                val call = checked.newCall(builder.build())
                if (closed.get()) call.cancel()
                return call.execute().also { monitor.advance(Stage.AUTH) }
            }
            if (secret != null) {
                request("/api/devices/pair", json("code" to secret, "label" to "beardr Android")).use {
                    expect(it, Stage.AUTH)
                    auth.acceptPairing(it)
                }
            } else {
                // A local Keystore failure belongs to authentication, not the DNS stage.
                try { auth.restore() } catch (failure: GatewayFailure) {
                    stage = Stage.AUTH
                    throw failure
                }
            }
            request("/api/session").use {
                expect(it, Stage.AUTH)
                val role = JSONObject(body(it, 4096)).optString("role")
                if (role !in setOf("owner", "device")) throw versionFailure()
            }
            notify(Diagnostic(Stage.AUTH)); stage = Stage.VERSION
            request("/api/build").use {
                expect(it, Stage.VERSION)
                if (!HEX.matches(JSONObject(body(it, 4096)).optString("id"))) throw versionFailure()
            }
            notify(Diagnostic(Stage.VERSION)); stage = Stage.HERDR
            val panes = request("/api/panes").use {
                expect(it, Stage.HERDR)
                val entries = JSONArray(body(it, 2 * 1024 * 1024))
                List(entries.length()) { i ->
                    val item = entries.getJSONObject(i)
                    Pane(item.getJSONObject("host").getString("id"), item.getString("terminalId"), item.getString("label"))
                }
            }
            request("/api/hosts").use {
                expect(it, Stage.HERDR)
                val hosts = JSONArray(body(it, 256 * 1024))
                if ((0 until hosts.length()).any { i -> hosts.getJSONObject(i).optString("status") == "local_unavailable" }) {
                    throw GatewayFailure("herdr_unavailable", "호스트에서 herdr 세션이 실행 중인지 확인하세요.")
                }
            }
            notify(Diagnostic(Stage.HERDR))
            return panes
        } catch (error: Exception) {
            val failure = when (error) {
                is GatewayFailure -> error
                is UnknownHostException -> GatewayFailure("dns_failed", "주소를 확인하세요. Tailscale 주소라면 기기가 같은 tailnet에 연결되어 있는지 확인하세요.")
                is SSLException -> GatewayFailure("tls_failed", "인증서가 주소와 일치하는지, 기기 시간이 맞는지 확인하세요.")
                is JSONException -> versionFailure()
                is IOException -> when (stage) {
                    Stage.DNS -> GatewayFailure("dns_failed", "주소와 네트워크를 확인하세요.")
                    Stage.TCP -> GatewayFailure("tcp_failed", "호스트의 접속 경로와 방화벽을 확인하세요.")
                    Stage.TLS -> GatewayFailure("tls_failed", "HTTPS 인증서와 접속 경로를 확인하세요.")
                    else -> GatewayFailure("gateway_request_failed", "게이트웨이와 네트워크 상태를 확인하고 다시 시도하세요.")
                }
                else -> GatewayFailure("connection_failed", "연결 정보를 확인하고 다시 시도하세요.")
            }
            notify(Diagnostic(stage, failure.code, failure.guidance))
            throw failure
        }
    }

    private fun body(response: Response, limit: Long): String {
        val source = response.body?.source() ?: throw versionFailure()
        if (source.request(limit + 1)) throw versionFailure()
        return source.readUtf8()
    }

    private fun versionFailure() = GatewayFailure("gateway_version_unsupported", "지원하는 beardr 게이트웨이인지 확인하세요.")

    private fun expect(response: Response, stage: Stage) {
        if (response.isSuccessful) return
        val code = runCatching { JSONObject(response.peekBody(4096).string()).getJSONObject("error").getString("code") }.getOrNull()
        throw when (code) {
            "invalid_code" -> GatewayFailure(code, "코드가 맞지 않거나 만료되었습니다. 호스트에서 새 코드나 QR을 발급하세요.")
            "unauthenticated", "invalid_origin" -> GatewayFailure(code, "게이트웨이 주소와 페어링을 확인하세요.")
            "rate_limited", "identity_rate_limited" -> GatewayFailure(code, "요청이 너무 많습니다. 잠시 뒤 다시 시도하세요.")
            "pairing_unavailable" -> GatewayFailure(code, "호스트에서 게이트웨이의 상태 디렉터리와 권한을 확인하세요.")
            "herdr_unavailable" -> GatewayFailure(code, "호스트에서 herdr 세션이 실행 중인지 확인하세요.")
            "build_unavailable" -> GatewayFailure("frontend_build_missing", "호스트에서 게이트웨이 프런트엔드를 빌드하세요.")
            else -> when {
                response.code in 300..399 -> GatewayFailure("gateway_request_failed", "리디렉션을 따르지 않습니다. 최종 HTTPS 주소를 입력하세요.")
                response.code == 401 || response.code == 403 -> GatewayFailure("unauthenticated", "게이트웨이 주소와 페어링을 확인하세요.")
                stage == Stage.VERSION -> versionFailure()
                else -> GatewayFailure("gateway_not_running", "호스트에서 게이트웨이가 실행 중인지 확인하세요.")
            }
        }
    }

    private fun builder(path: String) = Request.Builder().url(base.resolve(path)!!).also(auth::apply)
    fun attach(pane: Pane, cols: Int, rows: Int, callbacks: Session.Callbacks): Session =
        Session(pane, cols, rows, callbacks).also { it.start(http, builder("/api/ws").build()) }
    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        // TLS socket shutdown can send a close notification; never do it on the UI thread.
        cleanup.execute { http.dispatcher.cancelAll(); http.connectionPool.evictAll() }
    }

    private companion object { val cleanup = Executors.newSingleThreadExecutor() }

    class Session(private val pane: Pane, private var cols: Int, private var rows: Int,
        private val callbacks: Callbacks) : WebSocketListener(), AutoCloseable {
        interface Callbacks {
            fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit)
            fun status(code: String, guidance: String)
        }
        private var socket: WebSocket? = null
        private var stopped = false
        private var open = false
        private var ready = false
        private var snapshotSeen = false
        private var received = 0L
        private var acked = 0L
        private var nextId = 0L
        private var pending: Long? = null
        private var pendingSince = 0L
        private val queue = ArrayDeque<JSONObject>()
        @Synchronized fun start(client: OkHttpClient, request: Request) { socket = client.newWebSocket(request, this) }

        @Synchronized override fun onOpen(webSocket: WebSocket, response: Response) {
            if (stopped) return
            open = true
            send(json("type" to "attach", "hostId" to pane.host, "terminalId" to pane.terminal, "cols" to cols, "rows" to rows))
        }

        @Synchronized override fun onMessage(webSocket: WebSocket, text: String) {
            if (stopped) return
            try {
                val msg = JSONObject(text)
                when (val type = msg.getString("type")) {
                    "snapshot", "pty-data" -> {
                        val snapshot = type == "snapshot"
                        require(snapshot != snapshotSeen)
                        val bytes = Base64.decode(msg.getString("data"), Base64.NO_WRAP)
                        val offset = msg.getLong("offset")
                        require(offset == received + bytes.size)
                        snapshotSeen = true
                        received = offset
                        if (snapshot && msg.optString("role") == "observer") callbacks.status("WS_OBSERVER", "다른 화면에서 입력 중입니다. 이 화면에서는 볼 수만 있습니다.")
                        callbacks.output(bytes, snapshot) { ack(offset) }
                    }
                    "input-ready" -> {
                        require(snapshotSeen)
                        ready = true
                        resize(cols, rows)
                        callbacks.status("WS_READY", "연결됨")
                    }
                    "input-accepted", "error" -> {
                        if (type == "error" && !msg.has("id")) {
                            finish("WS_GATEWAY_ERROR", "게이트웨이에서 터미널 연결을 끝냈습니다.")
                            return
                        }
                        require(msg.getLong("id") == pending)
                        pending = null
                        if (type == "error") callbacks.status("WS_INPUT_REJECTED", "입력이 거부되었습니다. 다시 보내지 않았습니다.")
                        drain()
                    }
                    "pty-exit" -> finish("WS_ENDED", "터미널 연결이 끝났습니다.")
                    else -> throw IllegalArgumentException()
                }
            } catch (_: Exception) { finish("WS_PROTOCOL", "게이트웨이와 터미널 메시지 형식이 맞지 않습니다.") }
        }

        @Synchronized override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            finish("WS_PROTOCOL", "게이트웨이가 지원하지 않는 메시지를 보냈습니다.")
        }
        @Synchronized private fun ack(offset: Long) {
            if (!stopped && offset >= acked) { acked = offset; send(json("type" to "pty-ack", "offset" to offset)) }
        }
        @Synchronized fun resize(cols: Int, rows: Int) {
            if (this.cols == cols && this.rows == rows && !ready) return
            this.cols = cols; this.rows = rows
            if (open && ready && !stopped) send(json("type" to "resize", "cols" to cols, "rows" to rows))
        }
        fun text(text: String) { if (text.isNotEmpty()) input(json("type" to "input", "data" to text)) }
        fun keys(vararg keys: String) { input(json("type" to "send-keys", "keys" to JSONArray(keys.toList()))) }
        fun scroll(steps: Int, column: Int, row: Int) = input(json("type" to "scroll", "scroll" to
            json("action" to "wheel", "steps" to steps, "column" to column, "row" to row, "modifiers" to 0)))
        @Synchronized private fun input(frame: JSONObject) {
            if (stopped || !ready) return
            if (pending != null && android.os.SystemClock.elapsedRealtime() - pendingSince > 10_000) {
                finish("WS_INPUT_TIMEOUT", "입력 응답이 없어 연결을 종료했습니다. 입력을 다시 보내지 않았습니다.")
                return
            }
            if (queue.size >= 64 || frame.toString().toByteArray().size > 256 * 1024 - 64) {
                callbacks.status("WS_INPUT_LIMIT", "처리할 수 있는 입력 크기 또는 대기 한도를 넘었습니다.")
                return
            }
            queue.add(frame)
            drain()
        }
        private fun drain() {
            if (stopped || !ready || pending != null || queue.isEmpty()) return
            nextId = (nextId + 1) and 0xffffffffL
            pending = nextId
            pendingSince = android.os.SystemClock.elapsedRealtime()
            send(queue.removeFirst().put("id", nextId))
        }
        private fun send(frame: JSONObject) {
            if (!stopped && socket?.send(frame.toString()) != true) finish("WS_SEND", "웹소켓에 메시지를 보내지 못했습니다.")
        }
        @Synchronized override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            finish("WS_CLOSED", "웹소켓 연결이 끝났습니다.")
        }
        @Synchronized override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            if (t is SSLException) finish("TLS_WS", "웹소켓의 HTTPS 인증서를 확인하세요.")
            else if (response?.code == 401 || response?.code == 403) finish("AUTH_WS", "터미널 접근이 거부되었습니다. 페어링을 확인하세요.")
            else finish("WS_CONNECT", "웹소켓에 연결하지 못했습니다.")
        }
        private fun finish(code: String, guidance: String) {
            if (stopped) return
            close()
            callbacks.status(code, guidance)
        }
        @Synchronized override fun close() {
            if (stopped) return
            stopped = true
            queue.clear()
            socket?.close(1000, null)
        }
    }
}
