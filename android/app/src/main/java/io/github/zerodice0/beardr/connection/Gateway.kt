package io.github.zerodice0.beardr.connection

import java.util.Base64
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage
import okhttp3.Call
import okhttp3.Callback
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.EventListener
import okhttp3.Handshake
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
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

class GatewayFailure(val code: String, val guidance: String, val httpStatus: Int? = null) : IOException()
data class Pane(val host: String, val terminal: String, val label: String, val id: String,
    val selectable: Boolean = true, val machine: String = host, val workspace: String = "", val workspaceId: String = "",
    val tab: String = "", val tabId: String = "", val agent: String = "", val agentStatus: String = "",
    val summary: String = "", val color: String = "", val project: String = "", val linkedWorktree: Boolean = false,
    val stateChange: Long = 0, val fullLabel: String = "", val cwdName: String = "", val hostStatus: String = "",
    val hostPlatform: String = "")

class Gateway(private val host: HostIdentity, private val auth: GatewayAuth, transport: OkHttpClient = OkHttpClient()) : AutoCloseable {
    private val base = host.origin.toHttpUrl()
    private val http = transport.newBuilder().followRedirects(false).followSslRedirects(false)
        .retryOnConnectionFailure(false).callTimeout(10, TimeUnit.SECONDS).pingInterval(15, TimeUnit.SECONDS).build()
    private val closed = AtomicBoolean()

    suspend fun list(input: PairingInput?, notify: (Diagnostic) -> Unit): List<Pane> = withContext(Dispatchers.IO) {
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
            fun send(request: Request): Response {
                val call = checked.newCall(request)
                if (closed.get()) call.cancel()
                return call.execute().also { monitor.advance(Stage.AUTH) }
            }
            suspend fun request(path: String): Response = send(auth.authorize(builder(path)))
            if (input != null) {
                auth.pair(input, ::send)
            } else {
                // A local Keystore failure belongs to authentication, not the DNS stage.
                try { auth.restore() } catch (failure: GatewayFailure) {
                    stage = Stage.AUTH
                    throw failure
                }
            }
            request("/api/session").use {
                expectResponse(it, Stage.AUTH)
                val role = JSONObject(body(it, 4096)).optString("role")
                if (role !in setOf("owner", "device")) throw versionFailure()
            }
            notify(Diagnostic(Stage.AUTH)); stage = Stage.VERSION
            request("/api/build").use {
                expectResponse(it, Stage.VERSION)
                if (!HEX.matches(JSONObject(body(it, 4096)).optString("id"))) throw versionFailure()
            }
            notify(Diagnostic(Stage.VERSION)); stage = Stage.HERDR
            val panes = request("/api/panes").use {
                expectResponse(it, Stage.HERDR)
                val entries = JSONArray(body(it, 2 * 1024 * 1024))
                List(entries.length()) { i ->
                    val item = entries.getJSONObject(i)
                    val machine = item.getJSONObject("host")
                    val workspace = item.optJSONObject("workspace")
                    val tab = item.optJSONObject("tab")
                    Pane(machine.getString("id"), item.getString("terminalId"), item.getString("label"),
                        item.getString("paneId"), machine = machine.optString("label", machine.getString("id")),
                        workspace = workspace?.optString("label").orEmpty(), workspaceId = workspace?.optString("id").orEmpty(),
                        tab = tab?.optString("label").orEmpty(), tabId = tab?.optString("id").orEmpty(),
                        agent = item.optString("agent"), agentStatus = item.optString("agentStatus"),
                        summary = item.optString("summary"), color = item.optString("color"),
                        project = workspace?.optString("repoName").orEmpty(),
                        linkedWorktree = workspace?.optJSONObject("worktree")?.optBoolean("isLinkedWorktree") == true,
                        stateChange = item.optLong("stateChangeSeq"), fullLabel = item.optString("fullLabel"),
                        cwdName = item.optString("cwdName"))
                }
            }
            val hosts = request("/api/hosts").use {
                expectResponse(it, Stage.HERDR)
                val entries = JSONArray(body(it, 256 * 1024))
                List(entries.length(), entries::getJSONObject)
            }
            val selectableHosts = hosts.mapNotNull { host ->
                val status = host.optString("status")
                host.getString("id").takeIf { host.opt("stale") == false && (status == "local" || status == "connected") }
            }.toSet()
            val byId = hosts.associateBy { it.getString("id") }
            val listed = panes.map { pane ->
                val machine = byId[pane.host]
                pane.copy(selectable = pane.host in selectableHosts, hostStatus = machine?.optString("status").orEmpty(),
                    hostPlatform = machine?.optString("platform").orEmpty())
            }
            if (listed.none { it.selectable } && hosts.any { it.optString("status") == "local_unavailable" }) {
                throw GatewayFailure("herdr_unavailable", "호스트에서 herdr 세션이 실행 중인지 확인하세요.")
            }
            notify(Diagnostic(Stage.HERDR))
            listed
        } catch (error: Exception) {
            val failure = when (error) {
                is CancellationException -> throw error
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
            notify(Diagnostic(stage, failure.code, failure.guidance, failure.httpStatus))
            throw failure
        }
    }

    private fun body(response: Response, limit: Long): String {
        val source = response.body?.source() ?: throw versionFailure()
        if (source.request(limit + 1)) throw versionFailure()
        return source.readUtf8()
    }

    private fun builder(path: String) = Request.Builder().url(base.resolve(path)!!)

    internal suspend fun readKeybindings(hostId: String, path: String?): String? = withContext(Dispatchers.IO) {
        val url = base.resolve("/api/keybindings")!!.newBuilder().addQueryParameter("hostId", hostId)
        path?.let { url.addQueryParameter("path", it) }
        val call = http.newCall(auth.authorize(Request.Builder().url(url.build())))
        if (closed.get()) call.cancel()
        call.execute().use { response ->
            expectResponse(response, Stage.HERDR)
            val text = JSONObject(body(response, 2 * 1024 * 1024)).get("text")
            when (text) { JSONObject.NULL -> null; is String -> text; else -> throw versionFailure() }
        }
    }

    suspend fun attach(pane: Pane, cols: Int, rows: Int, callbacks: Session.Callbacks, takeOver: Boolean = false): Session =
        withContext(Dispatchers.IO) { auth.authorize(builder("/api/ws")) }.let { request ->
            check(!closed.get())
            Session(pane, cols, rows, callbacks, takeOver).also { it.start(http, request) }
        }
    internal suspend fun graphics(listener: WebSocketListener): WebSocket =
        withContext(Dispatchers.IO) { auth.authorize(builder("/api/graphics")) }.let { request ->
            check(!closed.get())
            http.newWebSocket(request, listener)
        }

    internal suspend fun attachImage(pane: Pane, session: Session, bytes: ByteArray): Boolean {
        val token = session.imageToken() ?: throw GatewayFailure("input_not_ready", "터미널에 연결된 뒤 이미지를 첨부하세요.")
        if (bytes.size > MAX_IMAGE_BYTES) throw GatewayFailure("image_too_large", "이미지는 32 MiB 이하만 보낼 수 있습니다.")
        val url = base.resolve("/api/pane/image")!!.newBuilder().addQueryParameter("hostId", pane.host)
            .addQueryParameter("terminalId", pane.terminal).build()
        val request = auth.authorize(Request.Builder().url(url).header("X-Beardr-Image-Token", token)
            .post(bytes.toRequestBody("application/octet-stream".toMediaType())))
        return session.enqueueImage(http.newCall(request)).await()
    }

    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        // TLS socket shutdown can send a close notification; never do it on the UI thread.
        cleanup.execute { http.dispatcher.cancelAll(); http.connectionPool.evictAll() }
    }

    companion object {
        private val cleanup = Executors.newSingleThreadScheduledExecutor()
        internal const val MAX_IMAGE_BYTES = 32 * 1024 * 1024
    }

    class Session(private val pane: Pane, private var cols: Int, private var rows: Int,
        private val callbacks: Callbacks, private val takeOver: Boolean) : WebSocketListener(), AutoCloseable {
        interface Callbacks {
            fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit)
            fun status(code: String, guidance: String)
            fun ended(code: String, guidance: String) = status(code, guidance)
            fun inputReady(canAttachImage: Boolean) = Unit
            fun scrollOffset(offset: Long) = Unit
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
        private var pendingScroll: String? = null
        private var pendingSince = 0L
        private sealed interface Input {
            data class Frame(val value: JSONObject) : Input
            data class Image(val call: Call, val result: CompletableDeferred<Boolean>) : Input
        }
        private val queue = ArrayDeque<Input>()
        private var uploading: Input.Image? = null
        private var token: String? = null
        @Synchronized internal fun imageToken() = token.takeIf { ready && !stopped }
        @Synchronized internal fun enqueueImage(call: Call): CompletableDeferred<Boolean> {
            check(ready && !stopped && token != null)
            check(uploading == null && queue.none { it is Input.Image } && queue.size < 64)
            val task = Input.Image(call, CompletableDeferred())
            queue.add(task)
            drain()
            return task.result
        }
        @Synchronized fun isClosed(): Boolean = stopped
        @Synchronized fun start(client: OkHttpClient, request: Request) { socket = client.newWebSocket(request, this) }

        @Synchronized override fun onOpen(webSocket: WebSocket, response: Response) {
            if (stopped) return
            open = true
            send(json("type" to if (takeOver) "take-over" else "attach", "hostId" to pane.host, "terminalId" to pane.terminal, "cols" to cols, "rows" to rows))
        }

        @Synchronized override fun onMessage(webSocket: WebSocket, text: String) {
            if (stopped) return
            try {
                val msg = JSONObject(text)
                when (val type = msg.getString("type")) {
                    "snapshot", "pty-data" -> {
                        val snapshot = type == "snapshot"
                        require(snapshot != snapshotSeen)
                        val bytes = Base64.getDecoder().decode(msg.getString("data"))
                        val offset = msg.getLong("offset")
                        require(offset == received + bytes.size)
                        snapshotSeen = true
                        received = offset
                        if (snapshot && msg.optString("role") == "observer") callbacks.status("WS_OBSERVER", "다른 곳에서 사용 중입니다. 이 화면에서는 볼 수만 있습니다.")
                        callbacks.output(bytes, snapshot) { ack(offset) }
                    }
                    "input-ready" -> {
                        require(snapshotSeen)
                        ready = true
                        resize(cols, rows)
                        token = msg.optString("imageToken").takeIf { it.length == 32 }
                        callbacks.status("WS_READY", "연결됨")
                        callbacks.inputReady(token != null)
                    }
                    "input-accepted", "error" -> {
                        if (type == "error" && !msg.has("id")) {
                            finishStreamError(msg.optString("code"))
                            return
                        }
                        require(msg.getLong("id") == pending)
                        val scroll = pendingScroll
                        pending = null
                        pendingScroll = null
                        if (type == "input-accepted" && scroll != null) {
                            val raw = msg.opt("offsetFromBottom")
                            val offset = when (raw) {
                                is Int -> raw.toLong()
                                is Long -> raw
                                else -> throw IllegalArgumentException()
                            }
                            require(offset >= 0)
                            callbacks.scrollOffset(offset)
                        }
                        if (type == "error") {
                            if (msg.optString("code") == "pane_not_found") {
                                finishStreamError("pane_not_found")
                                return
                            }
                            if (scroll != "position") callbacks.status("WS_INPUT_REJECTED", "입력이 거부되었습니다. 다시 보내지 않았습니다.")
                        }
                        drain()
                    }
                    "pty-exit" -> endReason(msg.optString("reason", "pty-exit"), msg.optInt("exitCode").takeUnless { msg.isNull("exitCode") })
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
        fun scrollBottom() = input(json("type" to "scroll", "scroll" to json("action" to "bottom")))
        fun scrollPosition() = input(json("type" to "scroll", "scroll" to json("action" to "position")))
        @Synchronized private fun input(frame: JSONObject) {
            if (stopped || !ready) return
            val scroll = scrollWithOffset(frame)
            // A wheel or another command can make a pending position stale. Only
            // coalesce adjacent requests so a later query still observes that input.
            val queued = queue.lastOrNull() as? Input.Frame
            if (scroll != null && (queue.isEmpty() && pendingScroll == scroll ||
                queued != null && scrollWithOffset(queued.value) == scroll)) return
            if (pending != null && (System.nanoTime() / 1_000_000) - pendingSince > 10_000) {
                finish("WS_INPUT_TIMEOUT", "입력 응답이 없어 연결을 종료했습니다. 입력을 다시 보내지 않았습니다.")
                return
            }
            if (queue.size >= 64 || frame.toString().toByteArray().size > 256 * 1024 - 64) {
                callbacks.status("WS_INPUT_LIMIT", "처리할 수 있는 입력 크기 또는 대기 한도를 넘었습니다.")
                return
            }
            queue.add(Input.Frame(frame))
            drain()
        }
        private fun scrollWithOffset(frame: JSONObject) = frame.optJSONObject("scroll")?.optString("action")
            ?.takeIf { it == "position" || it == "bottom" }

        private fun drain() {
            if (stopped || !ready || pending != null || uploading != null || queue.isEmpty()) return
            when (val next = queue.removeFirst()) {
                is Input.Frame -> {
                    nextId = (nextId + 1) and 0xffffffffL
                    pending = nextId
                    pendingScroll = scrollWithOffset(next.value)
                    pendingSince = (System.nanoTime() / 1_000_000)
                    send(next.value.put("id", nextId))
                }
                is Input.Image -> {
                    uploading = next
                    next.call.enqueue(object : Callback {
                        override fun onFailure(call: Call, e: IOException) = finishImage(next, Result.failure(e))
                        override fun onResponse(call: Call, response: Response) = finishImage(next, runCatching {
                            response.use {
                                val source = it.body?.source() ?: throw IOException()
                                if (source.request(8193)) throw IOException()
                                val body = JSONObject(source.readUtf8())
                                if (!it.isSuccessful) {
                                    val code = body.optString("error").ifEmpty { body.optString("code") }
                                    val guidance = when (code) {
                                        "image_too_large" -> "이미지는 32 MiB 이하만 보낼 수 있습니다."
                                        "invalid_image_format" -> "지원하지 않는 이미지 형식입니다."
                                        "image_prefix_pending" -> "터미널 입력을 마친 뒤 이미지를 다시 첨부하세요."
                                        else -> "이미지를 첨부하지 못했습니다. 연결 상태를 확인하세요."
                                    }
                                    throw GatewayFailure(code, guidance)
                                }
                                body.optBoolean("usedFallback")
                            }
                        })
                    })
                }
            }
        }

        @Synchronized private fun finishImage(task: Input.Image, result: Result<Boolean>) {
            if (uploading !== task) return
            uploading = null
            result.fold(task.result::complete, task.result::completeExceptionally)
            drain()
        }

        private fun clearInputs() {
            (queue.filterIsInstance<Input.Image>() + listOfNotNull(uploading)).forEach { task ->
                task.call.cancel()
                task.result.completeExceptionally(IOException("Terminal attachment ended"))
            }
            uploading = null
            token = null
            queue.clear()
        }
        private fun send(frame: JSONObject) {
            if (!stopped && socket?.send(frame.toString()) != true) finish("WS_SEND", "웹소켓에 메시지를 보내지 못했습니다.")
        }
        @Synchronized override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            when {
                code == 1008 && reason == "unauthenticated" -> finishStreamError(reason)
                code == 1011 && reason in streamErrorHelp -> finishStreamError(reason)
                else -> endReason(reason)
            }
        }
        @Synchronized override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            if (t is SSLException) finish("TLS_WS", "웹소켓의 HTTPS 인증서를 확인하세요.")
            else if (response?.code == 401 || response?.code == 403) finish("AUTH_WS", REPAIR_GUIDANCE)
            else finish("WS_CONNECT", "웹소켓에 연결하지 못했습니다.")
        }
        private fun endReason(reason: String, exitCode: Int? = null) = when (reason) {
            "pty-exit" -> finish("WS_ENDED", "터미널 종료" + (exitCode?.let { " ($it)" } ?: ""))
            "takeover" -> finish("WS_TAKEOVER", "다른 클라이언트가 연결을 가져갔습니다.")
            "flow-control" -> finish("WS_FLOW_CONTROL", "출력이 밀려 연결이 끊겼습니다.")
            else -> finish("WS_CLOSED", "웹소켓 연결이 끝났습니다.")
        }
        private fun finishStreamError(code: String) {
            val guidance = streamErrorHelp[code]
            if (guidance == null) finish("WS_GATEWAY_ERROR", "게이트웨이에서 터미널 연결을 끝냈습니다.")
            else finish(code, guidance)
        }
        @Synchronized fun disconnect() {
            stopped = true
            clearInputs()
            val previous = socket ?: return
            socket = null
            // Release the pane at the gateway even if a bridge delays relaying TCP shutdown.
            if (open && previous.send(json("type" to "detach").toString()) && previous.close(1000, null)) {
                cleanup.schedule({ previous.cancel() }, 1, TimeUnit.SECONDS)
            } else {
                cleanup.execute { previous.cancel() }
            }
        }
        private fun finish(code: String, guidance: String) {
            if (stopped) return
            close()
            callbacks.ended(code, guidance)
        }
        @Synchronized override fun close() {
            if (stopped) return
            stopped = true
            clearInputs()
            socket?.close(1000, null)
        }
    }
}

private const val REPAIR_GUIDANCE = "터미널 접근이 거부되었습니다. 호스트 목록에서 이 호스트를 삭제하고 다시 페어링하세요."
internal val streamErrorHelp = mapOf(
    "unauthenticated" to REPAIR_GUIDANCE,
    "attach_busy" to "다른 곳에서 사용 중입니다. 그 클라이언트의 연결을 끊은 뒤 다시 연결하세요.",
    "pane_not_found" to "pane을 찾을 수 없습니다. 호스트에 다시 연결해 pane 목록을 갱신하세요.",
    "unknown_host" to "게이트웨이에서 이 호스트를 찾을 수 없습니다. 호스트 목록을 확인하세요.",
    "machine_unavailable" to "저장 머신에 연결할 수 없습니다.",
    "machine_auth_required" to "게이트웨이에서 저장 머신의 SSH 인증을 확인하세요.",
    "machine_host_key_error" to "게이트웨이 관리자에게 저장 머신의 SSH 호스트 키 확인을 요청하세요.",
    "machine_ssh_unsupported" to "게이트웨이에 OpenSSH 8.7 이상이 필요합니다.",
    "machine_herdr_missing" to "저장 머신에서 herdr 실행 파일을 찾을 수 없습니다.",
    "machine_target_changed" to "저장 머신의 SSH 대상이 바뀌었습니다. 게이트웨이 관리자에게 확인하세요.",
    "machine_session_refused" to "저장 머신이 새 SSH 세션을 거부했습니다. 세션 한도를 확인하세요.",
    "machine_incompatible" to "저장 머신의 herdr 버전 또는 설정이 호환되지 않습니다.",
)

internal fun versionFailure() = GatewayFailure("gateway_version_unsupported", "지원하는 beardr 게이트웨이인지 확인하세요.")

internal fun expectResponse(response: Response, stage: Stage) {
    if (response.isSuccessful) return
    val error = runCatching { JSONObject(response.peekBody(4096).string()).getJSONObject("error") }.getOrNull()
    val code = error?.optString("code")
    fun failure(code: String, help: String) = GatewayFailure(code, help, response.code)
    throw when (code) {
        "invalid_qr_secret" -> failure(code, "QR이 만료되었거나 이미 사용되었습니다. 호스트에서 새 QR을 발급하세요.")
        "invalid_code" -> {
            val attempts = (error.opt("attemptsRemaining") as? Int)?.takeIf { it >= 0 }
            val remaining = attempts?.let { " 남은 시도: ${it}회." }.orEmpty()
            failure(code, "코드가 맞지 않거나 만료되었습니다. 호스트에서 직접 입력 코드를 다시 확인하세요.$remaining")
        }
        "invalid_pairing_credential" -> failure(code, "호스트와 앱을 업데이트한 뒤 새 QR이나 코드를 발급하세요.")
        "unauthenticated", "invalid_origin" -> failure(code, "게이트웨이 주소와 페어링을 확인하세요.")
        "rate_limited", "identity_rate_limited" -> {
            val seconds = response.header("Retry-After")?.toLongOrNull()?.takeIf { it > 0 }
            failure(code, "요청이 너무 많습니다. ${seconds?.let { "${it}초" } ?: "잠시"} 뒤 다시 시도하세요.")
        }
        "pairing_unavailable" -> failure(code, "호스트에서 게이트웨이의 상태 디렉터리와 권한을 확인하세요.")
        "herdr_unavailable" -> failure(code, "호스트에서 herdr 세션이 실행 중인지 확인하세요.")
        "build_unavailable" -> failure("frontend_build_missing", "호스트에서 게이트웨이 프런트엔드를 빌드하세요.")
        "remote_keybindings_unsupported" -> failure(code, "저장 머신의 키 설정 파일은 읽을 수 없습니다.")
        "path_outside_pi_directory" -> failure(code, "pi 설정 디렉터리 안의 keybindings.json 경로를 입력하세요.")
        "keybindings_read_failed" -> failure(code, "호스트에서 파일의 형식과 권한을 확인하세요.")
        else -> when {
            response.code in 300..399 -> failure("gateway_http_error", "리디렉션을 따르지 않습니다. 최종 HTTPS 주소를 입력하세요.")
            response.code == 401 || response.code == 403 -> failure("unauthenticated", "게이트웨이 주소와 페어링을 확인하세요.")
            stage == Stage.VERSION && response.code == 404 -> failure("gateway_version_unsupported", "게이트웨이를 업데이트하세요.")
            else -> failure("gateway_http_error", "게이트웨이 주소와 호스트의 실행 상태를 확인하세요.")
        }
    }
}
