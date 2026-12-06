package dev.zerodice0.beardr

import android.util.Base64
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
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
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLException

private const val COOKIE = "__Host-beardr_device"
private val HEX = Regex("[a-f0-9]{64}")
private fun json(vararg values: Pair<String, Any>) = JSONObject(mapOf(*values))

class GatewayFailure(val code: String, val guidance: String) : IOException()
data class Pane(val host: String, val terminal: String, val label: String)

class Gateway(address: String, private val store: IdentityStore) : AutoCloseable {
    private val base: HttpUrl = address.trim().toHttpUrlOrNull()?.takeIf {
        it.encodedPath == "/" && it.encodedQuery == null && it.encodedFragment == null &&
            it.encodedUsername.isEmpty() && it.encodedPassword.isEmpty() &&
            (it.isHttps || (BuildConfig.DEBUG && it.host == "127.0.0.1"))
    } ?: throw GatewayFailure("ADDRESS_INVALID", "경로가 없는 HTTPS 게이트웨이 주소를 입력하세요.")
    private val origin = base.toString().removeSuffix("/")
    private val http = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
        .callTimeout(10, TimeUnit.SECONDS).pingInterval(15, TimeUnit.SECONDS).build()
    private var cookie: String? = null

    fun list(code: String): List<Pane> {
        checkBuild()
        if (code.isNotBlank()) pair(code.trim())
        else cookie = try { store.load(origin) } catch (_: Exception) {
            throw GatewayFailure("AUTH_STORE", "저장된 인증을 열 수 없습니다. 새 코드로 페어링하세요.")
        }
        return request("/api/panes").use { response ->
            expect(response, "AUTH_PANES")
            try {
                val panes = JSONArray(response.body?.string().orEmpty())
                List(panes.length()) { i ->
                    val item = panes.getJSONObject(i)
                    Pane(item.getJSONObject("host").getString("id"), item.getString("terminalId"), item.getString("label"))
                }
            } catch (_: JSONException) { throw versionFailure() }
        }
    }

    private fun versionFailure() = GatewayFailure("GATEWAY_VERSION", "지원하는 beardr 게이트웨이인지 확인하세요.")
    private fun checkBuild() = request("/api/build").use { response ->
        if (response.code == 401 || response.code == 403) expect(response, "AUTH_INGRESS")
        if (!response.isSuccessful) throw versionFailure()
        val build = try { JSONObject(response.body?.string().orEmpty()).optString("id") }
            catch (_: JSONException) { throw versionFailure() }
        if (!HEX.matches(build)) throw versionFailure()
    }

    private fun pair(code: String) {
        request("/api/devices/pair", json("code" to code, "label" to "beardr Android spike")).use { response ->
            expect(response, "AUTH_PAIR")
            val value = response.headers("Set-Cookie").map { it.substringBefore(';').split('=', limit = 2) }
                .firstOrNull { it.size == 2 && it[0] == COOKIE }?.get(1)
                ?.takeIf { it.matches(Regex("[A-Za-z0-9_-]{32,256}")) }
                ?: throw versionFailure()
            try { store.save(origin, value) } catch (_: Exception) {
                throw GatewayFailure("AUTH_STORE", "인증을 Keystore에 저장하지 못했습니다.")
            }
            cookie = value
        }
    }

    private fun expect(response: Response, stage: String) {
        if (response.isSuccessful) return
        val code = runCatching { JSONObject(response.peekBody(4096).string()).getJSONObject("error").getString("code") }.getOrNull()
        val hint = when (code) {
            "invalid_code" -> "페어링 코드가 올바르지 않거나 만료되었습니다."
            "unauthenticated", "invalid_origin" -> "게이트웨이 접근이나 인증이 거부되었습니다. 주소와 페어링 코드를 확인하세요."
            "rate_limited", "identity_rate_limited" -> "요청이 너무 많습니다. 잠시 뒤 다시 시도하세요."
            "herdr_unavailable" -> "게이트웨이에서 herdr 세션에 연결하지 못했습니다."
            else -> "게이트웨이가 요청을 처리하지 못했습니다. (HTTP ${response.code})"
        }
        throw GatewayFailure("${stage}_${response.code}", hint)
    }

    private fun builder(path: String) = Request.Builder().url(base.resolve(path)!!).header("Origin", origin)
        .apply { cookie?.let { header("Cookie", "$COOKIE=$it") } }
    private fun request(path: String, body: JSONObject? = null): Response {
        val req = builder(path).apply { body?.let { post(it.toString().toRequestBody("application/json".toMediaType())) } }
        return try { http.newCall(req.build()).execute() } catch (_: SSLException) {
            throw GatewayFailure("TLS_FAILED", "HTTPS 인증서와 기기 시간을 확인하세요.")
        } catch (_: IOException) {
            throw GatewayFailure("ADDRESS_UNREACHABLE", "게이트웨이에 닿지 못했습니다. 주소와 네트워크를 확인하세요.")
        }
    }

    fun attach(pane: Pane, cols: Int, rows: Int, callbacks: Session.Callbacks): Session =
        Session(pane, cols, rows, callbacks).also { it.start(http, builder("/api/ws").build()) }
    override fun close() { http.dispatcher.cancelAll(); http.connectionPool.evictAll() }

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
            finish("WS_CLOSED_$code", "웹소켓 연결이 끝났습니다.")
        }
        @Synchronized override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            if (t is SSLException) finish("TLS_WS", "웹소켓의 HTTPS 인증서를 확인하세요.")
            else if (response?.code == 401 || response?.code == 403) finish("AUTH_WS_${response.code}", "터미널 접근이 거부되었습니다. 페어링을 확인하세요.")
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
