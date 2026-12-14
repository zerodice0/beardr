package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.HerdrAction
import io.github.zerodice0.beardr.HerdrKeys
import io.github.zerodice0.beardr.HerdrTarget
import android.util.Log
import java.util.Base64
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage
import okhttp3.Call
import okhttp3.Callback
import okhttp3.Authenticator
import okhttp3.CookieJar
import okhttp3.EventListener
import okhttp3.Handshake
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.encodeUtf8
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import io.github.zerodice0.beardr.push.RemotePushStatus
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.UnknownHostException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SSLException
import kotlin.coroutines.resumeWithException

internal const val GATEWAY_CALL_TIMEOUT_MS = 10_000L
internal const val PANE_CLOSE_CAPABILITY = "pane-close"
internal const val PANE_PREVIEW_CAPABILITY = "pane-preview"
internal const val OUTPUT_SEARCH_CAPABILITY = "output-search"
private const val PANE_CLOSE_PROGRAMS_CAPABILITY = "pane-close-programs"
private const val COMMAND_OUTCOME_UNKNOWN = "명령 결과를 확인하지 못했습니다. 목록을 먼저 확인하세요."
private const val CLOSE_OUTCOME_UNKNOWN = "닫기가 완료됐는지 확인하지 못했습니다. 목록에서 상태를 확인하세요."

private val HEX = Regex("[a-f0-9]{64}")
private fun json(vararg values: Pair<String, Any>) = JSONObject(mapOf(*values))

/** Names only the failure type: exception messages can carry the host address the user connected to. */
internal fun panePrefetchFailureLog(failure: Throwable): String =
    "Pane challenge prefetch failed: ${failure.javaClass.name}"

internal fun panePrefetchScope(dispatcher: CoroutineDispatcher = Dispatchers.IO,
    reportFailure: (Throwable) -> Unit = { failure -> Log.w("beardr", panePrefetchFailureLog(failure)) }): CoroutineScope =
    CoroutineScope(dispatcher + SupervisorJob() + CoroutineExceptionHandler { _, failure -> reportFailure(failure) })

private const val PANE_LIMIT = 2L * 1024 * 1024
private const val HOST_LIMIT = 256L * 1024

internal sealed interface ApprovalPreviewResult
internal enum class ApprovalResult : ApprovalPreviewResult { Applied, Stale, InputHeld, Unavailable, Unsupported, Unreviewable }

internal data class ApprovalTarget(val host: String, val pane: String, val requestId: String, val expiresAtMs: Long)
// Keep the response and token out of generated toString() implementations.
internal class ApprovalPreview private constructor(
    val tool: String, val detail: String, val decision: DecisionTarget,
) : ApprovalPreviewResult {
    class DecisionTarget internal constructor(val target: ApprovalTarget, val reviewToken: String)
    companion object {
        // The complete socket reply is at most 4096 bytes; the gateway only renames/flattens its fields.
        const val BODY_LIMIT = 4096L
        fun parse(target: ApprovalTarget, bytes: ByteArray): ApprovalPreviewResult = runCatching {
            require(bytes.size <= BODY_LIMIT)
            val data = approvalPreviewFields(bytes.decodeToString(throwOnInvalidSequence = true))
            require(data.keys == setOf("requestId", "tool", "detail", "expiresAtMs", "reviewToken"))
            require(data["requestId"] == target.requestId && AppSignature.hex(target.requestId, 32))
            val expires = data["expiresAtMs"] as Long
            require(expires > 0 && expires == target.expiresAtMs)
            val tool = data["tool"] as String
            val detail = data["detail"] as String
            val token = data["reviewToken"] as String
            require(tool.isNotBlank() && tool.encodeToByteArray(throwOnInvalidSequence = true).size <= 64 &&
                tool.none { it.isISOControl() })
            require(detail.isNotEmpty())
            detail.encodeToByteArray(throwOnInvalidSequence = true)
            require(AppSignature.hex(token, 32))
            ApprovalPreview(tool, detail, DecisionTarget(target, token))
        }.getOrElse { ApprovalResult.Unreviewable }
    }
}

/** Validates the flat JSON envelope before org.json can accept lenient syntax or duplicate keys. */
private fun approvalPreviewFields(input: String): Map<String, Any> {
    var index = 0
    fun peek() = input.getOrNull(index)
    fun ws() {
        while (true) when (peek()) {
            ' ', '\t', '\n', '\r' -> index++
            else -> return
        }
    }
    fun expect(ch: Char) { ws(); require(peek() == ch); index++ }
    fun string(): String {
        expect('"')
        val start = index - 1
        while (true) {
            val ch = input[index++]
            if (ch == '"') break
            require(ch >= ' ')
            if (ch == '\\') when (input[index++]) {
                '"', '\\', '/', 'b', 'f', 'n', 'r', 't' -> Unit
                'u' -> repeat(4) { require(input[index++].let { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) }
                else -> error("Invalid JSON escape")
            }
        }
        return org.json.JSONArray("[${input.substring(start, index)}]").getString(0)
    }
    fun number(): Long {
        val start = index
        while (peek()?.let { it in '0'..'9' } == true) index++
        require(index > start && (index == start + 1 || input[start] != '0'))
        return input.substring(start, index).toLong()
    }
    expect('{')
    val fields = mutableMapOf<String, Any>()
    repeat(5) { field ->
        if (field > 0) expect(',')
        val name = string()
        expect(':')
        ws()
        val value = if (name == "expiresAtMs") number() else string()
        require(fields.put(name, value) == null)
    }
    expect('}')
    ws()
    require(index == input.length)
    return fields
}

/** Checked again at the network interceptor, including nonce requests, before any bytes leave. */
internal fun interface ApprovalSendGuard { fun check() }

class GatewayFailure(val code: String, val guidance: String, val httpStatus: Int? = null,
    val retryAfterSeconds: Long? = null) : IOException()
data class EmptyWorkspace(val id: String, val label: String)

data class Pane(val host: String, val terminal: String, val label: String, val id: String,
    val selectable: Boolean = true, val machine: String = host, val workspace: String = "", val workspaceId: String = "",
    val tab: String = "", val tabId: String = "", val agent: String = "", val agentStatus: String = "",
    val summary: String = "", val project: String = "", val linkedWorktree: Boolean = false,
    val stateChange: Long = 0, val fullLabel: String = "", val cwdName: String = "", val hostStatus: String = "",
    val hostPlatform: String = "", val repoKey: String = "", val emptyParents: List<EmptyWorkspace> = emptyList())

class Gateway internal constructor(private val host: HostIdentity, private val auth: GatewayAuth,
    transport: OkHttpClient = OkHttpClient(), private val expectedGatewayId: String? = null,
    routeRestore: Boolean = false) : AutoCloseable {
    @Volatile internal var gatewayId: String? = null
        private set
    @Volatile internal var retryAnotherRoute = false
        private set
    // A switched route must stream a snapshot before it can switch again.
    @Volatile internal var canSwitchSocket = !routeRestore
    internal val isLan get() = host.fingerprint != null
    @Volatile internal var pairingCompleted = false
        private set
    @Volatile internal var oldRegistrationRevocationUnconfirmed = false
        private set
    private val base = host.origin.toHttpUrl()
    private val policy = transport.newBuilder().apply { if (host.fingerprint != null) lanTls(host) }
        .followRedirects(false).followSslRedirects(false)
        .retryOnConnectionFailure(false).authenticator(Authenticator.NONE).proxyAuthenticator(Authenticator.NONE)
        .cookieJar(CookieJar.NO_COOKIES).cache(null).callTimeout(GATEWAY_CALL_TIMEOUT_MS, TimeUnit.MILLISECONDS).pingInterval(15, TimeUnit.SECONDS)
        .addNetworkInterceptor { chain ->
            chain.request().tag(ApprovalSendGuard::class.java)?.check()
            val response = chain.proceed(chain.request())
            // Surface the hold to the caller instead of letting OkHttp replay a signed GET on 503.
            if (response.code == 503 && response.header("Retry-After")?.toIntOrNull() == 0 &&
                chain.request().tag(SignedWrite::class.java) != null) {
                response.newBuilder().removeHeader("Retry-After").build()
            } else response
        }.build()
    private val closed = AtomicBoolean()
    internal data class Capabilities(val flags: Set<String> = emptySet(), val keyGeneration: Int = 0) {
        val herdrCommands get() = "herdr-commands" in flags
        val herdrKeys get() = herdrCommands && "herdr-keys" in flags
    }

    private val currentCapabilities = MutableStateFlow(Capabilities())
    internal val capabilities = currentCapabilities.asStateFlow()
    private fun publishCapabilities(flags: Set<String>) {
        currentCapabilities.update { old ->
            val next = old.copy(flags = flags)
            // Invalidate cached keys even if rollback and recovery occur between two UI frames.
            if (old.herdrKeys && !next.herdrKeys) next.copy(keyGeneration = old.keyGeneration + 1) else next
        }
    }

    internal fun supports(capability: String): Boolean = capability in capabilities.value.flags
    internal fun usesCredential(credential: io.github.zerodice0.beardr.storage.StoredCredential.App) = auth.usesCredential(credential)
    internal val supportsHerdrCommands get() = capabilities.value.herdrCommands
    internal val supportsHerdrKeys get() = capabilities.value.herdrKeys
    internal val supportsPaneCatalog get() = supports("pane-catalog")
    internal val supportsPanePreview get() = supports(PANE_PREVIEW_CAPABILITY)
    internal val supportsApprovalReview get() = supports("approval-review")
    internal val supportsPaneClose get() = supports(PANE_CLOSE_CAPABILITY)
    internal val supportsOutputSearch get() = supports(OUTPUT_SEARCH_CAPABILITY)
    internal val supportsClosePreview get() = supportsPaneClose && supports(PANE_CLOSE_PROGRAMS_CAPABILITY)
    private val http = client()
    // Images have separate 90 s gateway receive and SSH budgets.
    private val imageHttp = http.newBuilder().callTimeout(200, TimeUnit.SECONDS)
        .readTimeout(95, TimeUnit.SECONDS).writeTimeout(95, TimeUnit.SECONDS).build()
    // 900 s to receive the video, 900 s for SSH storage, plus 50 s for auth and response overhead.
    private val videoHttp = http.newBuilder().callTimeout(1850, TimeUnit.SECONDS)
        .readTimeout(910, TimeUnit.SECONDS).writeTimeout(35, TimeUnit.SECONDS).build()

    // The interceptor can finish after a detached socket's replacement has selected a
    // different ticket. Keep the lifetime and signing signal local to this upgrade.
    private class PaneUpgrade {
        val signed = CompletableDeferred<Unit>()
        @Volatile var detached = false
    }

    private fun client(listener: EventListener? = null): OkHttpClient {
        // The challenge uses a plain call with the same TLS and redirect policy as the outer call.
        val checked = policy.newBuilder().eventListener(object : EventListener() {
            override fun dnsEnd(call: Call, domainName: String, inetAddressList: List<InetAddress>) {
                listener?.dnsEnd(call, domainName, inetAddressList)
            }
            override fun connectStart(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy) {
                listener?.connectStart(call, inetSocketAddress, proxy)
            }
            override fun secureConnectStart(call: Call) { listener?.secureConnectStart(call) }
            override fun secureConnectEnd(call: Call, handshake: Handshake?) { listener?.secureConnectEnd(call, handshake) }
            override fun connectEnd(call: Call, address: InetSocketAddress, proxy: Proxy, protocol: Protocol?) {
                listener?.connectEnd(call, address, proxy, protocol)
            }
            override fun requestHeadersStart(call: Call) {
                call.request().tag(SignedWrite::class.java)?.beforeHeaders()
                listener?.requestHeadersStart(call)
            }
        }).build()
        return checked.newBuilder().addInterceptor { chain ->
            val request = chain.request()
            val upgrade = request.tag(PaneUpgrade::class.java)
            fun discardAfterFailure() {
                if (upgrade?.detached == true) {
                    // A null argument means discard *all*, not "this request had no ticket".
                    request.tag(PaneChallenge::class.java)?.let { discardPaneChallenge(it) }
                } else discardPaneChallenge()
            }
            try {
                if (closed.get()) throw IOException("Gateway closed")
                if (request.tag(SignedWrite::class.java) == null || request.header("Signature") != null) chain.proceed(request)
                else {
                    val revoking = request.method == "DELETE" && request.url.encodedPath == AppSignature.DEVICE
                    if (revoking || request.url.encodedPath == AppSignature.PUSH) auth.restore()
                    auth.execute(request, { challenge ->
                        val guard = request.tag(ApprovalSendGuard::class.java)
                        val guarded = if (guard == null) challenge else
                            challenge.newBuilder().tag(ApprovalSendGuard::class.java, guard).build()
                        send(checked, guarded).also { if (revoking) checkRevokeUnauthorized(it) }
                    }) { signed ->
                        if (closed.get()) throw IOException("Gateway closed")
                        upgrade?.signed?.complete(Unit)
                        chain.proceed(signed)
                    }.also { if (it.code >= 400 && !it.isTargetRefusal()) discardAfterFailure() }
                }
            } catch (error: IOException) {
                if (request.tag(PaneChallenge::class.java) == null || request.url.encodedPath != AppSignature.CHALLENGE) {
                    discardAfterFailure()
                }
                throw error
            } catch (_: Exception) {
                discardAfterFailure()
                // OkHttp rethrows non-I/O interceptor failures on its dispatcher. Do not include request data in the error.
                throw GatewayFailure("invalid_app_request", "앱 인증 요청을 준비하지 못했습니다. 앱과 게이트웨이 버전을 확인하세요.")
            }
        }.build()
    }

    // A stale target doesn't invalidate a separate pane challenge. Unknown errors still do.
    private fun Response.isTargetRefusal(): Boolean {
        if (code != 404 && code != 409) return false
        val path = request.url.encodedPath
        return when (path) {
            AppSignature.HERDR_COMMAND -> when (gatewayError(this)?.opt("code")) {
                "command_target_not_found", "unknown_host" -> code == 404
                "command_target_changed" -> code == 409
                else -> false
            }
            AppSignature.HERDR_KEYS -> code == 404 && gatewayError(this)?.opt("code") == "unknown_host"
            AppSignature.APPROVAL, AppSignature.APPROVAL_PREVIEW -> approvalRefusal(this) != null
            AppSignature.CLOSE, AppSignature.CLOSE_PREVIEW -> when (gatewayError(this)?.opt("code")) {
                "close_target_not_found", "unknown_host" -> code == 404
                "close_target_changed" -> code == 409
                "close_requires_herdr", "close_confirmation_required" -> code == 409 && path == AppSignature.CLOSE
                else -> false
            }
            AppSignature.SEARCH -> code == 404 && gatewayError(this)?.opt("code") in setOf("search_pane_not_found", "unknown_host")
            else -> false
        }
    }

    private fun send(client: OkHttpClient, request: Request): Response = client.newCall(request).let { call ->
        if (closed.get()) call.cancel()
        call.execute()
    }

    private fun Request.Builder.authenticated(): Request = tag(SignedWrite::class.java, SignedWrite()).build()

    internal suspend fun list(input: PairingInput?, notify: (Diagnostic) -> Unit): PaneCatalog =
        list(input, allowUnavailable = false, notify = notify)

    internal suspend fun list(input: PairingInput?, allowUnavailable: Boolean, guard: ApprovalSendGuard? = null,
        notify: (Diagnostic) -> Unit): PaneCatalog = withContext(Dispatchers.IO) {
        var stage = Stage.DNS
        try {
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
                override fun requestHeadersStart(call: Call) = advance(Stage.AUTH)
            }
            val checked = client(monitor)
            fun send(request: Request): Response = send(checked, request).also { monitor.advance(Stage.AUTH) }
            fun request(path: String): Response = send(builder(path).tag(ApprovalSendGuard::class.java, guard).authenticated())
            if (input != null) {
                oldRegistrationRevocationUnconfirmed = !auth.pair(input, ::send)
                pairingCompleted = true
            } else {
                // A local Keystore failure belongs to authentication, not the DNS stage.
                try { auth.restore() } catch (failure: GatewayFailure) {
                    stage = Stage.AUTH
                    throw failure
                }
            }
            val session = send(builder("/api/session").tag(ApprovalSendGuard::class.java, guard)
                .header("Prefer", "include-build-id").authenticated())
                .use(::readSession)
            publishCapabilities(session.flags)
            notify(Diagnostic(Stage.AUTH)); stage = Stage.VERSION
            // Absence alone identifies a peer that needs the old version probe.
            val buildId = session.buildId ?: request("/api/build").use {
                expectResponse(it, Stage.VERSION)
                JSONObject(body(it, 4096)).optString("id")
            }
            if (buildId !is String || !HEX.matches(buildId)) throw versionFailure()
            notify(Diagnostic(Stage.VERSION)); stage = Stage.HERDR
            val catalog = listCatalog(::request) ?: PaneCatalog(
                request("/api/panes").use(::parsePanes), request("/api/hosts").use(::parseHosts))
            if (!allowUnavailable && catalog.panes.none { it.selectable } && catalog.hosts?.any { it.status == "local_unavailable" } == true) {
                throw GatewayFailure("herdr_unavailable", "호스트에서 herdr 세션이 실행 중인지 확인하세요.")
            }
            notify(Diagnostic(Stage.HERDR))
            catalog
        } catch (error: Exception) {
            if (error is CancellationException) throw error
            val failure = (if (host.fingerprint != null) lanTransportFailure(error) else null) ?: when (error) {
                is GatewayFailure -> if (host.fingerprint != null && error.code == "unauthenticated")
                    GatewayFailure(error.code, "이 호스트에서 기존 기기 등록을 확인하지 못했습니다. PC의 herdr에서 beardr: Phone setup을 열어 새 QR로 페어링하세요.", error.httpStatus)
                else error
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
            if (failure.code in setOf("tls_pin_mismatch", "lan_tls_failed")) stage = Stage.TLS
            else if (failure.code == "app_auth_unsupported") stage = Stage.VERSION
            else if (failure.code in setOf("device_key_unavailable", "credential_store_failed", "app_repair_required")) stage = Stage.AUTH
            retryAnotherRoute = error is IOException && error !is GatewayFailure && retryRoute(stage, failure.code)
            notify(Diagnostic(stage, failure.code, failure.guidance, failure.httpStatus))
            throw failure
        }
    }

    private data class SessionDetails(val flags: Set<String>, val buildId: Any?)

    private fun readSession(response: Response): SessionDetails {
        expectResponse(response, Stage.AUTH)
        val data = try { JSONObject(body(response, 4096)) } catch (_: JSONException) { throw appUnsupported(response.code) }
        auth.checkSession(data)
        val flags = data.optJSONArray("capabilities")?.let { array ->
            (0 until array.length()).mapNotNull { array.opt(it) as? String }.toSet()
        }.orEmpty()
        val id = authenticatedGatewayId(host, data, flags)
        if (expectedGatewayId != null && id != expectedGatewayId) throw routeMismatch()
        gatewayId = id
        return SessionDetails(flags, data.opt("buildId"))
    }

    internal suspend fun refreshCapabilities() = refreshCapabilities(http)

    private suspend fun refreshCapabilities(client: OkHttpClient, guard: ApprovalSendGuard? = null) {
        // A rollback can invalidate the capabilities read when entering the workbench.
        val next = suspendCancellableCoroutine { continuation ->
            val call = client.newCall(builder("/api/session").tag(ApprovalSendGuard::class.java, guard).authenticated())
            continuation.invokeOnCancellation { call.cancel() }
            if (closed.get()) call.cancel()
            call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) = continuation.resumeWithException(e)
                override fun onResponse(call: Call, response: Response) =
                    continuation.resumeWith(runCatching { response.use(::readSession).flags })
            })
        }
        publishCapabilities(next)
    }

    /**
     * Reads the capabilities before a decision is sent. False means this route could not be reached:
     * the connection failed before the TLS handshake finished, so no request of any kind was sent
     * and the caller may try another route of the same gateway. Any later failure, a refusal and
     * a changed gateway identity are thrown, and so is a LAN key mismatch.
     */
    internal suspend fun refreshCapabilitiesIfReachable(guard: ApprovalSendGuard? = null): Boolean {
        // Approval starts with a new auth object on each route, not the workbench's restored one.
        withContext(Dispatchers.IO) { guard?.check(); auth.restore() }
        val connected = AtomicBoolean()
        val monitor = object : EventListener() {
            override fun secureConnectEnd(call: Call, handshake: Handshake?) { if (handshake != null) connected.set(true) }
            override fun connectEnd(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy, protocol: Protocol?) =
                connected.set(true)
            override fun requestHeadersStart(call: Call) = connected.set(true)
        }
        return try {
            refreshCapabilities(client(monitor), guard)
            true
        } catch (error: CancellationException) {
            throw error
        } catch (error: IOException) {
            if (!connected.get() && routeUnreachable(error, isLan)) false else throw error
        }
    }

    internal data class OverviewRead(val catalog: PaneCatalog, val observedUs: Long)

    // This method deliberately never probes session/build/catalog, not even to diagnose rollback.
    internal suspend fun readOverview(id: String, guard: ApprovalSendGuard): OverviewRead? {
        withContext(Dispatchers.IO) { guard.check(); auth.restore() }
        return suspendCancellableCoroutine { continuation ->
            val call = http.newCall(builder(AppSignature.OVERVIEW).tag(ApprovalSendGuard::class.java, guard).authenticated())
            continuation.invokeOnCancellation { call.cancel() }
            if (closed.get()) call.cancel()
            call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) = continuation.resumeWithException(e)
                override fun onResponse(call: Call, response: Response) = continuation.resumeWith(runCatching {
                    response.use {
                        val code = if (it.isSuccessful) null else gatewayError(it)?.optString("code")
                        if (it.code == 400 && code == "invalid_app_request" || it.code == 404 && code == "unknown_endpoint") {
                            return@use null
                        }
                        expectResponse(it, Stage.AUTH, requireBeardrUnauthorized = true)
                        if (it.code != 200) throw versionFailure()
                        val data = JSONObject(body(it, PANE_LIMIT + HOST_LIMIT + 4096))
                        if (authenticatedGatewayId(host, data, setOf("gateway-id")) != id) throw routeMismatch()
                        val observed = when (val value = data.opt("observedUs")) {
                            is Long -> value
                            is Int -> value.toLong()
                            else -> throw versionFailure()
                        }
                        if (observed <= 0) throw versionFailure()
                        OverviewRead(PaneCatalog(parsePanes(data.getJSONArray("panes")), parseHosts(data.getJSONArray("hosts"))), observed)
                    }
                })
            })
        }
    }

    // Null requests the two legacy reads. Any other failure must not trigger extra requests.
    internal suspend fun listCatalog(signing: Job? = null): PaneCatalog? = withContext(Dispatchers.IO) {
        // Resume on IO: a busy drawer layout must not postpone the next signature.
        signing?.join()
        listCatalog { path -> send(http, builder(path).authenticated()) }
    }

    private suspend fun listCatalog(request: (String) -> Response): PaneCatalog? {
        if (!supportsPaneCatalog) return null
        request(AppSignature.CATALOG).use { response ->
            val rolledBack = when (response.code) {
                400 -> gatewayError(response)?.optString("code") == "invalid_app_request"
                404 -> gatewayError(response)?.optString("code") == "unknown_endpoint"
                else -> false
            }
            if (!rolledBack) {
                expectResponse(response, Stage.HERDR)
                if (response.code != 200) throw versionFailure()
                val data = JSONObject(body(response, PANE_LIMIT + HOST_LIMIT + 64))
                return PaneCatalog(parsePanes(data.getJSONArray("panes")), parseHosts(data.getJSONArray("hosts")))
            }
        }
        refreshCapabilities()
        return null
    }

    // Keep routine list polling separate from session negotiation.
    internal suspend fun listPanes(): List<Pane> = withContext(Dispatchers.IO) {
        try {
            send(http, builder("/api/panes").authenticated()).use(::parsePanes)
        } catch (failure: GatewayFailure) {
            // When herdr stops, its panes are gone rather than temporarily unreadable.
            if (failure.code == "herdr_unavailable") emptyList() else throw failure
        }
    }

    internal suspend fun listHosts(): List<PaneHost> = withContext(Dispatchers.IO) {
        send(http, builder("/api/hosts").authenticated()).use(::parseHosts)
    }

    internal suspend fun closePane(pane: Pane) = closeTarget(pane, null)

    internal suspend fun closeTab(pane: Pane, terminalIds: List<String>) = closeTarget(pane, terminalIds)

    private suspend fun expectHerdrResponse(response: Response) {
        try {
            expectResponse(response, Stage.HERDR)
        } catch (failure: GatewayFailure) {
            val command = response.request.url.encodedPath == AppSignature.HERDR_COMMAND
            if ((response.code == 400 && failure.code == "invalid_app_request") ||
                (response.code == 404 && failure.code == "gateway_http_error")) {
                // Older gateways reject unknown signed routes before routing. Confirm via the session, never replay.
                try {
                    refreshCapabilities()
                } catch (_: IOException) {
                    throw failure
                }
                val supported = if (command) supportsHerdrCommands else supportsHerdrKeys
                if (!supported) throw versionFailure()
            } else if (command && response.code >= 500 && failure.code == "gateway_http_error") {
                throw commandOutcomeUnknown(response.code)
            }
            throw failure
        }
    }

    internal suspend fun readHerdrKeys(hostId: String): HerdrKeys? = withContext(Dispatchers.IO) {
        if (!supportsHerdrKeys) return@withContext null
        val url = base.resolve(AppSignature.HERDR_KEYS)!!.newBuilder().addQueryParameter("hostId", hostId).build()
        send(http, Request.Builder().url(url).authenticated()).use { response ->
            expectHerdrResponse(response)
            HerdrKeys.parse(JSONObject(body(response, 256 * 1024)))
        }
    }

    /**
     * The visible screen of [pane] as text, read without attaching, taking input or resizing.
     * Null when this gateway has no preview or the pane can no longer be read.
     */
    internal suspend fun readPanePreview(pane: Pane): String? = withContext(Dispatchers.IO) {
        if (!supportsPanePreview) return@withContext null
        val url = base.resolve(AppSignature.PANE_PREVIEW)!!.newBuilder().addQueryParameter("hostId", pane.host)
            .addQueryParameter("paneId", pane.id).addQueryParameter("terminalId", pane.terminal).build()
        send(http, Request.Builder().url(url).authenticated()).use { response ->
            if (response.code == 404 || response.code == 409) return@use null
            try {
                expectResponse(response, Stage.HERDR)
            } catch (failure: GatewayFailure) {
                if (response.code == 400 && failure.code == "invalid_app_request") {
                    // A rolled-back gateway rejects the unknown signed route. Re-read the capabilities, never replay.
                    try { refreshCapabilities() } catch (_: IOException) { throw failure }
                }
                throw failure
            }
            JSONObject(body(response, 16 * 1024)).optString("text", "")
        }
    }

    internal suspend fun localPage(link: HttpUrl): String = withContext(Dispatchers.IO) {
        require(base.isHttps && base.host.endsWith(".ts.net") && host.fingerprint == null)
        require(!link.isHttps && link.username.isEmpty() && link.password.isEmpty())
        val bytes = JSONObject().put("hostId", "local").put("port", link.port).toString().encodeUtf8()
        val request = builder(AppSignature.LOCAL_PAGE).post(SignedRequestBody(bytes, AppSignature.JSON))
            .tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON)).authenticated()
        send(http, request).use { response ->
            require(response.code == 200)
            val result = JSONObject(body(response, 4096))
            val ticket = result.getString("ticket")
            val port = result.getInt("port")
            require(AppSignature.hex(ticket, 64) && port != base.port && port in 1..65535)
            val target = base.newBuilder().port(port).encodedPath("/.beardr/open").build()
            val path = link.toString().substringAfter("://").substringAfter('/')
            "$target#$ticket/$path"
        }
    }

    internal suspend fun herdrCommand(pane: Pane, action: HerdrAction): HerdrTarget = withContext(Dispatchers.IO) {
        if (!supportsHerdrCommands) throw versionFailure()
        val bytes = action.request(pane).toString().encodeUtf8()
        if (bytes.size > 4096) throw GatewayFailure("invalid_command", "명령의 대상 정보가 너무 깁니다.")
        val request = builder(AppSignature.HERDR_COMMAND).post(SignedRequestBody(bytes, AppSignature.JSON))
            .tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON)).authenticated()
        send(http, request).use { response ->
            expectHerdrResponse(response)
            if (response.code != 200) throw commandOutcomeUnknown(response.code)
            val result = JSONObject(body(response, 64 * 1024))
            val target = result.optJSONObject("pane") ?: throw when (val reason = result.optString("reason")) {
                "single_tab" -> GatewayFailure(reason, "이 워크스페이스에는 탭이 하나뿐입니다.")
                "no_neighbor" -> GatewayFailure(reason, "그 방향에 pane이 없습니다.")
                else -> commandOutcomeUnknown(response.code)
            }
            HerdrTarget(target.getString("paneId"), target.getString("terminalId"),
                target.getString("workspaceId"), target.getString("tabId"))
        }
    }

    private fun approvalRefusal(response: Response): ApprovalResult? = when (response.code) {
        409 -> when (gatewayError(response)?.opt("code")) {
            "approval_stale" -> ApprovalResult.Stale
            "approval_input_held" -> ApprovalResult.InputHeld
            "approval_unavailable" -> ApprovalResult.Unavailable
            "approval_unreviewable" -> ApprovalResult.Unreviewable
            "approval_host_unsupported" -> ApprovalResult.Unsupported
            else -> null
        }
        404 -> ApprovalResult.Stale.takeIf { gatewayError(response)?.opt("code") == "approval_pane_not_found" }
        else -> null
    }

    private fun approvalRequest(path: String, target: ApprovalTarget, guard: ApprovalSendGuard?,
        vararg fields: Pair<String, Any>): Request {
        require(target.host == "local" && target.pane.isNotBlank() && AppSignature.hex(target.requestId, 32))
        val bytes = json("hostId" to target.host, "paneId" to target.pane, "requestId" to target.requestId,
            *fields).toString().encodeUtf8()
        return builder(path).post(SignedRequestBody(bytes, AppSignature.JSON))
            .tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON))
            .tag(ApprovalSendGuard::class.java, guard).authenticated()
    }

    internal suspend fun previewApproval(target: ApprovalTarget, guard: ApprovalSendGuard? = null): ApprovalPreviewResult =
        withContext(Dispatchers.IO) {
            if (!supportsApprovalReview) return@withContext ApprovalResult.Unsupported
            guard?.check()
            send(http, approvalRequest(AppSignature.APPROVAL_PREVIEW, target, guard)).use { response ->
                if (response.code != 200) return@use approvalRefusal(response) ?: throw responseFailure(response, Stage.HERDR)
                val source = response.body?.source()
                if (source == null || source.request(ApprovalPreview.BODY_LIMIT + 1)) ApprovalResult.Unreviewable
                else ApprovalPreview.parse(target, source.readByteArray())
            }
        }

    /** Answers the exact reviewed request once; a lost response never causes another POST. */
    internal suspend fun decideApproval(review: ApprovalPreview.DecisionTarget, approve: Boolean, guard: ApprovalSendGuard? = null): ApprovalResult =
        withContext(Dispatchers.IO) {
            if (!supportsApprovalReview) return@withContext ApprovalResult.Unsupported
            guard?.check()
            val request = approvalRequest(AppSignature.APPROVAL, review.target, guard,
                "decision" to if (approve) "approve" else "deny", "reviewToken" to review.reviewToken)
            send(http, request).use { response ->
                if (response.code == 200) ApprovalResult.Applied
                else approvalRefusal(response) ?: throw responseFailure(response, Stage.HERDR)
            }
        }

    private fun closeRequest(path: String, pane: Pane, terminalIds: List<String>?): Request {
        val target = if (terminalIds == null) json("kind" to "pane", "hostId" to pane.host,
            "paneId" to pane.id, "terminalId" to pane.terminal)
        else json("kind" to "tab", "hostId" to pane.host,
            "tabId" to pane.tabId, "terminalIds" to JSONArray(terminalIds.distinct()))
        val bytes = target.toString().encodeUtf8()
        if (bytes.size > 4096) throw GatewayFailure("invalid_close_target", "닫을 대상이 너무 많습니다. herdr에서 직접 닫으세요.")
        return builder(path).post(SignedRequestBody(bytes, AppSignature.JSON))
            .tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON)).authenticated()
    }

    private suspend fun closeTarget(pane: Pane, terminalIds: List<String>?) = withContext(Dispatchers.IO) {
        if (!supportsPaneClose) throw GatewayFailure("close_unsupported", "이 게이트웨이는 pane 닫기를 지원하지 않습니다.")
        send(http, closeRequest(AppSignature.CLOSE, pane, terminalIds)).use { response ->
            try {
                expectResponse(response, Stage.HERDR)
            } catch (failure: GatewayFailure) {
                if (failure.code != "gateway_http_error" || response.code < 500) throw failure
                throw GatewayFailure("close_outcome_unknown", CLOSE_OUTCOME_UNKNOWN, response.code)
            }
            if (response.code != 204) throw GatewayFailure("close_outcome_unknown", CLOSE_OUTCOME_UNKNOWN, response.code)
        }
    }

    /** Reads the pane's recent output without scrolling it or taking the input right. */
    internal suspend fun searchOutput(pane: Pane, query: String): OutputSearchResult = withContext(Dispatchers.IO) {
        if (!supportsOutputSearch) throw GatewayFailure("search_unsupported", "이 게이트웨이는 출력 검색을 지원하지 않습니다.")
        val bytes = json("hostId" to pane.host, "terminalId" to pane.terminal, "query" to query.trim())
            .toString().encodeUtf8()
        val request = builder(AppSignature.SEARCH).post(SignedRequestBody(bytes, AppSignature.JSON))
            .tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON)).authenticated()
        send(http, request).use { response ->
            expectResponse(response, Stage.HERDR)
            if (response.code != 200) throw versionFailure()
            OutputSearchResult.parse(JSONObject(body(response, 512 * 1024)))
        }
    }

    internal suspend fun previewClose(pane: Pane, terminalIds: List<String>?): Map<String, String> {
        if (!supportsClosePreview) return emptyMap()
        val requested = (terminalIds ?: listOf(pane.terminal)).toSet()
        val request = closeRequest(AppSignature.CLOSE_PREVIEW, pane, terminalIds)
        return suspendCancellableCoroutine { continuation ->
            val call = http.newCall(request)
            continuation.invokeOnCancellation { call.cancel() }
            if (closed.get()) call.cancel()
            call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) = continuation.resumeWithException(e)
                override fun onResponse(call: Call, response: Response) = continuation.resumeWith(runCatching {
                    response.use {
                        expectResponse(it, Stage.HERDR)
                        if (it.code != 200) throw versionFailure()
                        val programs = JSONObject(body(it, 16 * 1024)).getJSONObject("programs")
                        buildMap {
                            for (id in requested) (programs.opt(id) as? String)?.let { put(id, it) }
                        }
                    }
                })
            })
        }
    }

    private fun parsePanes(response: Response): List<Pane> {
        expectResponse(response, Stage.HERDR)
        return parsePanes(JSONArray(body(response, PANE_LIMIT)))
    }

    private fun parsePanes(entries: JSONArray): List<Pane> {
        return List(entries.length()) { i ->
            val item = entries.getJSONObject(i)
            val machine = item.getJSONObject("host")
            val workspace = item.optJSONObject("workspace")
            val tab = item.optJSONObject("tab")
            val worktree = workspace?.optJSONObject("worktree")
            val emptyParents = worktree?.optJSONArray("emptyParents")
            Pane(machine.getString("id"), item.getString("terminalId"), item.getString("label"),
                item.getString("paneId"), machine = machine.optString("label", machine.getString("id")),
                workspace = workspace?.optString("label").orEmpty(), workspaceId = workspace?.optString("id").orEmpty(),
                tab = tab?.optString("label").orEmpty(), tabId = tab?.optString("id").orEmpty(),
                agent = item.optString("agent"), agentStatus = item.optString("agentStatus"),
                summary = item.optString("summary"),
                project = workspace?.optString("repoName").orEmpty(),
                linkedWorktree = worktree?.optBoolean("isLinkedWorktree") == true,
                stateChange = item.optLong("stateChangeSeq"), fullLabel = item.optString("fullLabel"),
                cwdName = item.optString("cwdName"), repoKey = worktree?.optString("repoKey").orEmpty(),
                emptyParents = List(emptyParents?.length() ?: 0) { emptyParents?.optJSONObject(it) }
                    .mapNotNull { parent -> parent?.optString("id")?.takeIf(String::isNotBlank)?.let {
                        EmptyWorkspace(it, parent.optString("label"))
                    } })
        }
    }

    private fun parseHosts(response: Response): List<PaneHost> {
        expectResponse(response, Stage.HERDR)
        return parseHosts(JSONArray(body(response, HOST_LIMIT)))
    }

    private fun parseHosts(entries: JSONArray): List<PaneHost> {
        return List(entries.length()) { i ->
            val host = entries.getJSONObject(i)
            PaneHost(host.getString("id"), host.optString("status"), host.opt("stale") != false,
                host.optString("platform"), (host.opt("updatedAt") as? Number)?.toLong()?.takeIf { it > 0 })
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
        send(http, Request.Builder().url(url.build()).authenticated()).use { response ->
            expectResponse(response, Stage.HERDR)
            val text = JSONObject(body(response, 2 * 1024 * 1024)).get("text")
            when (text) { JSONObject.NULL -> null; is String -> text; else -> throw versionFailure() }
        }
    }

    // The menu read shares the device signer. It only needs to yield until this signature
    // is ready, not until the server replies. No nonce or ticket escapes to the caller.
    internal fun prefetchPaneChallenge(): Job? {
        if (closed.get()) return null
        val ticket = auth.beginPaneChallenge() ?: return null
        return fetchPaneChallenge(ticket)
    }

    internal fun prefetchInitialPaneChallenge(): PaneChallenge? {
        if (closed.get()) return null
        val ticket = auth.beginPaneChallenge(forInitialPane = true) ?: return null
        fetchPaneChallenge(ticket)
        return ticket
    }

    private fun fetchPaneChallenge(ticket: PaneChallenge): Job {
        val signing = CompletableDeferred<Unit>()
        cleanup.schedule({ auth.discardPaneChallenge(ticket) }, PaneChallenge.MAX_AGE_MS, TimeUnit.MILLISECONDS)
        if (closed.get()) {
            auth.discardPaneChallenge(ticket)
            signing.complete(Unit)
            return signing
        }
        prefetchWorkers.launch {
            try {
                auth.fetchPaneChallenge(ticket) { signed ->
                    signing.complete(Unit)
                    val call = http.newCall(signed.newBuilder().tag(PaneChallenge::class.java, ticket).build())
                    if (closed.get() || !ticket.bind { cleanup.execute { call.cancel() } }) {
                        throw IOException("Pane challenge was discarded")
                    }
                    call.execute()
                }
            } finally {
                ticket.unbind()
                signing.complete(Unit)
            }
        }
        return signing
    }

    internal fun selectPaneChallenge(): PaneChallenge? = auth.selectPaneChallenge()

    internal fun readyPaneChallenge(ticket: PaneChallenge): PaneChallenge? = auth.readyPaneChallenge(ticket)

    internal fun discardPaneChallenge(ticket: PaneChallenge? = null) = auth.discardPaneChallenge(ticket)

    // OkHttp 4.12 WebSockets bypass SignedWrite's event hook and the HTTP network interceptor.
    // The gateway does not send Retry-After: 0 on 503. If a proxy adds it, OkHttp may resend the
    // upgrade once, but the gateway accepts its nonce at most once. Recheck this on OkHttp upgrades.
    suspend fun attach(pane: Pane, cols: Int, rows: Int, callbacks: Session.Callbacks,
        takeOver: Boolean = false, focus: Boolean = true): Session = attach(pane, cols, rows, callbacks, takeOver, focus, null)

    internal fun attach(pane: Pane, cols: Int, rows: Int, callbacks: Session.Callbacks,
        takeOver: Boolean, focus: Boolean, ticket: PaneChallenge?, observerOnly: Boolean = false): Session {
        check(!closed.get())
        return Session(pane, cols, rows, callbacks, takeOver, host.fingerprint != null, focus, supports("attach-focus"), supports("input-pipeline"),
            supports(BINARY_OUTPUT_CAPABILITY), observerOnly && !takeOver)
            .also {
                it.start(http, builder("/api/ws").tag(PaneChallenge::class.java, ticket).authenticated())
            }
    }

    internal fun graphicsHandshakeFailure(error: Throwable, response: Response?): GatewayFailure =
        socketHandshakeFailure(error, response, lan = host.fingerprint != null)

    internal suspend fun graphics(listener: WebSocketListener): WebSocket {
        check(!closed.get())
        return http.newWebSocket(builder("/api/graphics").authenticated(), listener)
    }

    // A plain 401 can come from a proxy. Only a recognized app-auth response can confirm revocation.
    private fun checkRevokeUnauthorized(response: Response) {
        if (response.code == 401 && (response.headers("WWW-Authenticate") != listOf("Beardr") ||
                gatewayError(response)?.optString("code") !in setOf("unauthenticated", "app_nonce_invalid", "app_clock_skew"))) {
            response.close()
            throw appUnsupported(response.code)
        }
    }

    internal suspend fun pushRegistration(method: String, payload: JSONObject? = null): RemotePushStatus? =
        suspendCancellableCoroutine { continuation ->
            val request = builder(AppSignature.PUSH).apply {
                when (method) {
                    "GET" -> get()
                    "DELETE" -> delete(SignedRequestBody(ByteString.EMPTY, null))
                    "PUT" -> {
                        val bytes = requireNotNull(payload).toString().encodeUtf8()
                        put(SignedRequestBody(bytes, AppSignature.JSON))
                        tag(AppPayload::class.java, AppPayload(bytes, AppSignature.JSON))
                    }
                    else -> error("Unsupported push request")
                }
            }.authenticated()
            val call = http.newCall(request)
            continuation.invokeOnCancellation { call.cancel() }
            if (closed.get()) call.cancel()
            call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) = continuation.resumeWithException(e)
                override fun onResponse(call: Call, response: Response) {
                    val result = runCatching {
                        response.use {
                            if (it.code == 404 || it.code == 405) throw GatewayFailure("push_unsupported",
                                "이 게이트웨이는 앱 알림을 지원하지 않습니다.", it.code)
                            if (it.code == 409 && gatewayError(it)?.optString("code") == "push_registration_conflict") {
                                throw io.github.zerodice0.beardr.push.PushConflict()
                            }
                            expectResponse(it, Stage.AUTH, requireBeardrUnauthorized = true)
                            if (method == "GET" && it.code == 200) {
                                val json = JSONObject(it.peekBody(4097).string().takeIf { text -> text.length <= 4096 }
                                    ?: throw IOException("Invalid push status"))
                                val state = json.getString("state").takeIf { value -> value in setOf("none", "linked", "needs_registration") }
                                    ?: throw IOException("Invalid push status")
                                val retryAt = if (state == "linked") when (val value = json.opt("retry_at")) {
                                    is Int -> value.toLong()
                                    is Long -> value
                                    else -> null
                                } else null
                                RemotePushStatus(state, retryAt?.takeIf { it in 0..(Long.MAX_VALUE / 1000) },
                                    json.opt("live_updates") == true)
                            } else if (method != "GET" && it.code == 204) null
                            else throw appUnsupported(it.code)
                        }
                    }.recoverCatching { throw if (it is org.json.JSONException) IOException("Invalid push status") else it }
                    continuation.resumeWith(result)
                }
            })
        }

    internal suspend fun revokeDevice(): Unit = suspendCancellableCoroutine { continuation ->
        val request = builder(AppSignature.DEVICE).delete(SignedRequestBody(ByteString.EMPTY, null)).authenticated()
        val call = http.newCall(request)
        continuation.invokeOnCancellation { call.cancel() }
        if (closed.get()) call.cancel()
        call.enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) = continuation.resumeWithException(e)
            override fun onResponse(call: Call, response: Response) {
                val result = runCatching {
                    response.use {
                        checkRevokeUnauthorized(it)
                        expectResponse(it, Stage.AUTH)
                        if (it.code != 204) throw appUnsupported(it.code)
                    }
                }
                continuation.resumeWith(result)
            }
        })
    }

    internal suspend fun attachImage(pane: Pane, session: Session, upload: AttachmentUpload, progress: (Long, Long) -> Unit): Boolean {
        val token = session.imageToken() ?: throw GatewayFailure("input_not_ready", "터미널에 연결된 뒤 파일을 첨부하세요.")
        val url = base.resolve(AppSignature.IMAGE)!!.newBuilder().addQueryParameter("hostId", pane.host)
            .addQueryParameter("terminalId", pane.terminal)
        val video = upload.kind == AttachmentKind.Video
        // v0.1.1 gateways ignore or misjudge kind=video, so never send it without the capability.
        if (video && !supports(VIDEO_CAPABILITY)) throw videoUnsupported()
        if (video) url.addQueryParameter("kind", "video")
        val request = Request.Builder().url(url.build()).header(AppSignature.IMAGE_TOKEN, token)
            .post(upload.requestBody(progress))
            .tag(FilePayload::class.java, FilePayload(upload.digest)).authenticated()
        val call = (if (video) videoHttp else imageHttp).newCall(request)
        val result = session.enqueueImage(call)
        try {
            return result.await()
        } finally {
            if (!result.isCompleted) call.cancel()
        }
    }

    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        discardPaneChallenge()
        // TLS socket shutdown can send a close notification; never do it on the UI thread.
        cleanup.execute { http.dispatcher.cancelAll(); http.connectionPool.evictAll() }
    }

    companion object {
        internal const val VIDEO_CAPABILITY = "video-attach"
        internal const val BINARY_OUTPUT_CAPABILITY = "pty-binary"
        private const val BINARY_HEADER = 9

        internal class BinaryOutput(val snapshot: Boolean, val observer: Boolean, val offset: Long, val payload: ByteArray)

        /** Throws on a short header, an unknown kind, or an offset that does not fit a signed 64-bit count. */
        internal fun parseBinaryOutput(frame: ByteString): BinaryOutput {
            require(frame.size >= BINARY_HEADER)
            val kind = frame[0].toInt() and 0xff
            require(kind in 1..3)
            var offset = 0L
            for (i in 7 downTo 0) offset = (offset shl 8) or (frame[1 + i].toLong() and 0xff)
            // A set top bit is a u64 above Long.MAX_VALUE; reject it rather than wrap negative.
            require(offset >= 0)
            return BinaryOutput(kind != 3, kind == 2, offset, frame.substring(BINARY_HEADER).toByteArray())
        }
        private val cleanup = Executors.newSingleThreadScheduledExecutor()
        private val prefetchWorkers = panePrefetchScope()
    }

    class Session(private val pane: Pane, private var cols: Int, private var rows: Int,
        private val callbacks: Callbacks, internal val takeOver: Boolean, private val lan: Boolean = false,
        private val focus: Boolean = true, private val supportsFocus: Boolean = false,
        private val supportsInputPipeline: Boolean = false,
        private val supportsBinaryOutput: Boolean = false,
        private val observerOnly: Boolean = false) : WebSocketListener(), AutoCloseable {
        interface Callbacks {
            fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit)
            fun status(code: String, guidance: String)
            fun ended(code: String, guidance: String) = status(code, guidance)
            fun inputReady(canAttachImage: Boolean) = Unit
            fun scrollOffset(offset: Long, revision: Long) = Unit
        }
        private var socket: WebSocket? = null
        private var snapshotRelease: CompletableDeferred<Boolean>? = null
        private val upgrade = PaneUpgrade()
        private var stopped = false
        private var open = false
        private var pendingFocus = false
        private var ready = false
        private var snapshotSeen = false
        private var received = 0L
        private var acked = 0L
        private var nextId = 0L
        private var inputWindow = 1
        // A resumed attachment can inherit a prefix from a previous writer.
        private var prefixMayBePending = true
        private data class ScrollRead(val action: String, val revision: Long)
        private data class Pending(val id: Long, val scroll: ScrollRead?, val barrier: Boolean)
        private val pending = ArrayDeque<Pending>()
        // Time the current head, not the time it already spent waiting behind other inputs.
        private var inputProgressNanos = 0L
        private sealed interface Input {
            data class Frame(val value: JSONObject, val scroll: ScrollRead?, val raw: String?, val wheel: Boolean) : Input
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
        internal suspend fun awaitSignature() = upgrade.signed.await()

        @Synchronized fun start(client: OkHttpClient, request: Request) {
            socket = client.newWebSocket(request.newBuilder().tag(PaneUpgrade::class.java, upgrade).build(), this)
        }

        @Synchronized override fun onOpen(webSocket: WebSocket, response: Response) {
            if (stopped) return
            open = true
            val attach = json("type" to if (takeOver) "take-over" else "attach", "hostId" to pane.host, "terminalId" to pane.terminal, "cols" to cols, "rows" to rows)
            if (observerOnly) attach.put("observerOnly", true)
            if (supportsFocus && (!focus || observerOnly)) attach.put("focus", false)
            if (supportsInputPipeline) attach.put("inputPipeline", true)
            if (supportsBinaryOutput) attach.put("binaryOutput", true)
            send(attach)
            if (pendingFocus) focusPane()
        }

        @Synchronized internal fun focusPane() {
            if (!supportsFocus || stopped) return
            pendingFocus = !open
            if (open) send(json("type" to "focus-pane"))
        }

        @Synchronized override fun onMessage(webSocket: WebSocket, text: String) {
            if (stopped) return
            try {
                val msg = JSONObject(text)
                when (val type = msg.getString("type")) {
                    "snapshot", "pty-data" -> {
                        // After negotiation the gateway must not mix in Base64 output.
                        require(!supportsBinaryOutput)
                        acceptOutput(type == "snapshot", Base64.getDecoder().decode(msg.getString("data")),
                            msg.getLong("offset"), observer = msg.optString("role") == "observer")
                    }
                    "input-ready" -> {
                        require(snapshotSeen && !ready && !observerOnly)
                        if (supportsInputPipeline) {
                            inputWindow = (msg.opt("inputWindow") as? Int)?.takeIf { it in 2..8 }
                                ?: throw IllegalArgumentException()
                        }
                        ready = true
                        resize(cols, rows)
                        token = msg.optString("imageToken").takeIf { AppSignature.hex(it, 32) }
                        callbacks.status("WS_READY", "연결됨")
                        callbacks.inputReady(token != null)
                    }
                    "input-accepted", "error" -> {
                        if (type == "error" && !msg.has("id")) {
                            finishStreamError(msg.optString("code"))
                            return
                        }
                        val id = msg.getLong("id")
                        val first = pending.firstOrNull()
                        if (type == "error" && supportsInputPipeline && msg.opt("discardAfter") == false) {
                            finish("WS_INPUT_REJECTED", "입력 ${id}번이 거부되어 연결을 종료했습니다. 입력을 다시 보내지 않았습니다.")
                            return
                        }
                        require(first != null && id == first.id)
                        pending.removeFirst()
                        inputProgressNanos = System.nanoTime()
                        val scroll = first.scroll
                        if (type == "input-accepted" && scroll != null) {
                            val raw = msg.opt("offsetFromBottom")
                            val offset = when (raw) {
                                is Int -> raw.toLong()
                                is Long -> raw
                                else -> throw IllegalArgumentException()
                            }
                            require(offset >= 0)
                            callbacks.scrollOffset(offset, scroll.revision)
                        }
                        if (type == "error") {
                            val code = msg.optString("code")
                            if (code == "pane_not_found" || supportsInputPipeline && code in streamErrorHelp) {
                                finishStreamError(code)
                                return
                            }
                            if (supportsInputPipeline && msg.opt("discardAfter") == true) {
                                finish("WS_INPUT_REJECTED", "입력 ${id}번의 처리에 실패했습니다. 이후 입력은 폐기됐으며 자동으로 다시 보내지 않았습니다.")
                                return
                            }
                            // A failed PTY write or paste need not have consumed the prefix.
                            if (first.barrier) prefixMayBePending = true
                            if (scroll?.action == "pi-reply" && code == "pi_reply_not_found") {
                                callbacks.status("PI_REPLY_NOT_FOUND", "마지막 답변의 시작을 찾지 못했습니다.")
                            } else if (scroll?.action != "position") {
                                val input = if (supportsInputPipeline) "입력 ${id}번이" else "입력이"
                                callbacks.status("WS_INPUT_REJECTED", "$input 거부되었습니다. 다시 보내지 않았습니다.")
                            }
                        }
                        drain()
                    }
                    "pty-exit" -> endReason(msg.optString("reason", "pty-exit"), msg.optInt("exitCode").takeUnless { msg.isNull("exitCode") })
                    else -> throw IllegalArgumentException()
                }
            } catch (_: Exception) { finish("WS_PROTOCOL", "게이트웨이와 터미널 메시지 형식이 맞지 않습니다.") }
        }

        // The text and binary forms share these checks, so offsets, snapshot ordering and the
        // observer notice mean the same on both.
        private fun acceptOutput(snapshot: Boolean, bytes: ByteArray, offset: Long, observer: Boolean) {
            require(snapshot != snapshotSeen)
            require(offset == received + bytes.size)
            snapshotSeen = true
            received = offset
            require(!snapshot || !observerOnly || observer)
            if (snapshot && observer) callbacks.status("WS_OBSERVER",
                if (observerOnly) "연결 경로가 바뀌어 보기 전용으로 열었습니다." else "보기 중 · 입력권 대기")
            callbacks.output(bytes, snapshot) { ack(offset) }
        }

        // Binary output is `[u8 kind][u64 LE offset][raw bytes]`: kind 1 and 2 are writer and
        // observer snapshots, kind 3 is data. It is valid only on a connection that asked for it.
        @Synchronized override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            if (stopped) return
            if (!supportsBinaryOutput) {
                finish("WS_PROTOCOL", "게이트웨이가 지원하지 않는 메시지를 보냈습니다.")
                return
            }
            try {
                val frame = parseBinaryOutput(bytes)
                acceptOutput(frame.snapshot, frame.payload, frame.offset, frame.observer)
            } catch (_: Exception) { finish("WS_PROTOCOL", "게이트웨이와 터미널 메시지 형식이 맞지 않습니다.") }
        }
        @Synchronized private fun ack(offset: Long) {
            if (!stopped && offset >= acked) { acked = offset; send(json("type" to "pty-ack", "offset" to offset)) }
        }
        @Synchronized fun resize(cols: Int, rows: Int) {
            if (this.cols == cols && this.rows == rows && !ready) return
            this.cols = cols; this.rows = rows
            if (open && ready && !stopped) send(json("type" to "resize", "cols" to cols, "rows" to rows))
        }
        fun text(text: String) { if (text.isNotEmpty()) input(json("type" to "input", "data" to text), raw = text) }
        fun keys(vararg keys: String) { input(json("type" to "send-keys", "keys" to JSONArray(keys.toList()))) }
        fun scroll(steps: Int, column: Int, row: Int) = input(json("type" to "scroll", "scroll" to
            json("action" to "wheel", "steps" to steps, "column" to column, "row" to row, "modifiers" to 0)), wheel = true)
        fun scrollPiReply(revision: Long) = input(json("type" to "scroll", "scroll" to json("action" to "pi-reply")), ScrollRead("pi-reply", revision))
        fun scrollBottom(revision: Long) = input(json("type" to "scroll", "scroll" to json("action" to "bottom")), ScrollRead("bottom", revision))
        fun scrollTo(offset: Long, revision: Long) = input(json("type" to "scroll", "scroll" to
            json("action" to "to", "offsetFromBottom" to offset)), ScrollRead("to", revision))
        fun scrollPosition(revision: Long) = input(json("type" to "scroll", "scroll" to json("action" to "position")), ScrollRead("position", revision))
        @Synchronized private fun input(frame: JSONObject, scroll: ScrollRead? = null, raw: String? = null, wheel: Boolean = false) {
            if (stopped || !ready) return
            // A wheel or another command can make a pending position stale. Only
            // coalesce adjacent requests so a later query still observes that input.
            val queued = queue.lastOrNull() as? Input.Frame
            if (scroll != null && (queue.isEmpty() && pending.lastOrNull()?.scroll == scroll || queued?.scroll == scroll)) return
            if (pending.isNotEmpty() && System.nanoTime() - inputProgressNanos > TimeUnit.SECONDS.toNanos(10)) {
                finish("WS_INPUT_TIMEOUT", "입력 응답이 없어 연결을 종료했습니다. 입력을 다시 보내지 않았습니다.")
                return
            }
            if (queue.size >= 64 || frame.toString().toByteArray().size > 256 * 1024 - 64) {
                callbacks.status("WS_INPUT_LIMIT", "처리할 수 있는 입력 크기 또는 대기 한도를 넘었습니다.")
                return
            }
            queue.add(Input.Frame(frame, scroll, raw, wheel))
            drain()
        }

        private fun drain() {
            while (!stopped && ready && uploading == null && pending.size < inputWindow && pending.lastOrNull()?.barrier != true) {
                when (val next = queue.firstOrNull() ?: return) {
                    is Input.Frame -> {
                        // Isolate possible attach PTY traffic; don't duplicate herdr's escape parser.
                        val maySetPrefix = next.raw?.let { '\u0002' in it || '\u001b' in it } == true
                        val barrier = supportsInputPipeline && (next.wheel || maySetPrefix || next.raw != null && prefixMayBePending)
                        if (barrier && pending.isNotEmpty()) return
                        if (next.raw != null || next.wheel) prefixMayBePending = maySetPrefix
                        queue.removeFirst()
                        nextId = (nextId + 1) and 0xffffffffL
                        if (pending.isEmpty()) inputProgressNanos = System.nanoTime()
                        pending.addLast(Pending(nextId, next.scroll, barrier))
                        send(next.value.put("id", nextId))
                    }
                    // Uploads run on a separate HTTP request, between two drained windows.
                    is Input.Image -> {
                        if (pending.isNotEmpty()) return
                        queue.removeFirst()
                        sendImage(next)
                    }
                }
            }
        }

        private fun sendImage(next: Input.Image) {
            uploading = next
            next.call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) =
                    finishImage(next, Result.failure((if (lan) lanTransportFailure(e) else null) ?: e))
                override fun onResponse(call: Call, response: Response) = finishImage(next, runCatching {
                    response.use {
                        if (!it.isSuccessful && gatewayError(it) != null) expectResponse(it, Stage.AUTH)
                        val source = it.body?.source() ?: throw IOException()
                        if (source.request(8193)) throw IOException()
                        val body = JSONObject(source.readUtf8())
                        if (!it.isSuccessful) {
                            val code = when (val value = body.optString("error").ifEmpty { body.optString("code") }) {
                                "image_too_large", "invalid_image_format", "video_too_large", "invalid_video_format", "image_prefix_pending" -> value
                                else -> "image_attach_failed"
                            }
                            val guidance = when (code) {
                                "image_too_large" -> "이미지는 32 MiB 이하만 보낼 수 있습니다."
                                "invalid_image_format" -> "지원하지 않는 이미지 형식입니다."
                                "video_too_large" -> "영상은 200 MiB 이하만 보낼 수 있습니다."
                                "invalid_video_format" -> "MP4, MOV, WebM만 영상으로 첨부할 수 있습니다."
                                "image_prefix_pending" -> "터미널 입력을 마친 뒤 파일을 다시 첨부하세요."
                                else -> "파일을 첨부하지 못했습니다. 연결 상태를 확인하세요."
                            }
                            throw GatewayFailure(code, guidance, it.code)
                        }
                        body.optBoolean("usedFallback")
                    }
                })
            })
        }

        @Synchronized private fun finishImage(task: Input.Image, result: Result<Boolean>) {
            if (uploading !== task) return
            uploading = null
            result.fold(task.result::complete, task.result::completeExceptionally)
            drain()
        }

        private fun stop() {
            upgrade.detached = true
            stopped = true
            upgrade.signed.complete(Unit)
            (queue.filterIsInstance<Input.Image>() + listOfNotNull(uploading)).forEach { task ->
                task.call.cancel()
                task.result.completeExceptionally(IOException("Terminal attachment ended"))
            }
            uploading = null
            token = null
            queue.clear()
            pending.clear()
        }
        private fun send(frame: JSONObject) {
            if (!stopped && socket?.send(frame.toString()) != true) finish("WS_SEND", "웹소켓에 메시지를 보내지 못했습니다.")
        }
        @Synchronized override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            if (snapshotRelease != null) {
                webSocket.close(1000, null)
                return
            }
            when {
                socketAuthFailure(code, reason) != null -> finishStreamError(reason)
                code == 1011 && reason in streamErrorHelp -> finishStreamError(reason)
                else -> endReason(reason)
            }
        }
        @Synchronized override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
            snapshotRelease?.complete(code == 1000 && reason == "normal")
        }
        @Synchronized override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            snapshotRelease?.complete(false)
            val failure = socketHandshakeFailure(t, response, lan)
            finish(failure.code, failure.guidance)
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
        /** The gateway releases the pane before replying to detach with a normal close. */
        @Synchronized internal fun releaseForSnapshot(): Deferred<Boolean> {
            snapshotRelease?.let { return it }
            val previous = socket
            if (!open || stopped || previous == null) {
                disconnect()
                return CompletableDeferred(false)
            }
            val released = CompletableDeferred<Boolean>()
            snapshotRelease = released
            stop()
            socket = null
            // Let the gateway initiate closing. A local close or I/O failure does not confirm release.
            if (previous.send(json("type" to "detach").toString())) {
                cleanup.schedule({ if (released.complete(false)) previous.cancel() }, 3, TimeUnit.SECONDS)
            } else {
                released.complete(false)
                cleanup.execute { previous.cancel() }
            }
            return released
        }
        @Synchronized fun disconnect() {
            stop()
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
            stop()
            socket?.close(1000, null)
        }
    }
}

internal const val REPAIR_GUIDANCE = "기기 인증이 만료되었거나 해지되었을 수 있습니다. 호스트 주소를 확인하고 다시 페어링하세요."
private const val AUTH_UNAVAILABLE = "앱 인증을 일시적으로 확인할 수 없습니다. 호스트의 시간과 저장 상태를 확인한 뒤 다시 시도하세요."
internal val streamErrorHelp = mapOf(
    "unauthenticated" to REPAIR_GUIDANCE,
    "app_auth_unavailable" to AUTH_UNAVAILABLE,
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

private fun commandOutcomeUnknown(status: Int) = GatewayFailure("command_outcome_unknown", COMMAND_OUTCOME_UNKNOWN, status)

internal fun versionFailure() = GatewayFailure("gateway_version_unsupported", "지원하는 beardr 게이트웨이인지 확인하세요.")

internal fun appUnsupported(status: Int? = null) = GatewayFailure("app_auth_unsupported",
    "이 게이트웨이는 앱 인증을 지원하지 않습니다. 호스트의 게이트웨이와 앱 버전을 확인하세요.", status)

internal fun socketAuthFailure(code: Int, reason: String): GatewayFailure? = when {
    code == 1008 && reason == "unauthenticated" -> GatewayFailure(reason, REPAIR_GUIDANCE)
    code == 1013 && reason == "app_auth_unavailable" -> GatewayFailure(reason, AUTH_UNAVAILABLE)
    else -> null
}

internal fun socketHandshakeFailure(error: Throwable, response: Response?, lan: Boolean = false): GatewayFailure = when {
    error is GatewayFailure -> error
    response != null && !response.isSuccessful -> responseFailure(response, Stage.AUTH)
    else -> (if (lan) lanTransportFailure(error) else null) ?: if (error is SSLException)
        GatewayFailure("TLS_WS", "웹소켓의 HTTPS 인증서를 확인하세요.")
    else GatewayFailure("WS_CONNECT", "웹소켓에 연결하지 못했습니다.")
}

internal fun gatewayError(response: Response): JSONObject? = runCatching {
    JSONObject(response.peekBody(4097).string().takeIf { it.encodeToByteArray().size <= 4096 } ?: return null)
        .getJSONObject("error")
}.getOrNull()

internal fun expectResponse(response: Response, stage: Stage, requireBeardrUnauthorized: Boolean = false) {
    if (response.isSuccessful) return
    // A proxy 401 is not proof that the gateway revoked this app device.
    if (requireBeardrUnauthorized && response.code == 401 &&
        (response.headers("WWW-Authenticate") != listOf("Beardr") ||
            gatewayError(response)?.optString("code") !in setOf("unauthenticated", "app_nonce_invalid", "app_clock_skew"))) {
        throw GatewayFailure("gateway_http_error", "게이트웨이 주소와 호스트의 실행 상태를 확인하세요.", response.code)
    }
    throw responseFailure(response, stage)
}

private fun responseFailure(response: Response, stage: Stage): GatewayFailure {
    val error = gatewayError(response)
    val code = error?.optString("code")
    fun failure(code: String, help: String) = GatewayFailure(code, help, response.code)
    if (stage == Stage.HERDR && code != null &&
        (response.code == 404 && code == "unknown_host" || response.code == 502 && code.startsWith("machine_"))) {
        streamErrorHelp[code]?.let { return failure(code, it) }
    }
    return when (code) {
        "invalid_qr_secret" -> failure(code, "QR이 만료되었거나 이미 사용되었습니다. 호스트에서 새 QR을 발급하세요.")
        "invalid_code" -> {
            val attempts = (error.opt("attemptsRemaining") as? Int)?.takeIf { it >= 0 }
            val remaining = attempts?.let { " 남은 시도: ${it}회." }.orEmpty()
            failure(code, "코드가 맞지 않거나 만료되었습니다. 호스트에서 직접 입력 코드를 다시 확인하세요.$remaining")
        }
        "invalid_pairing_credential" -> failure(code, "호스트와 앱을 업데이트한 뒤 새 QR이나 코드를 발급하세요.")
        "unauthenticated" -> failure(code, REPAIR_GUIDANCE)
        "invalid_origin" -> failure(code, "PC의 herdr에서 beardr: Phone setup에 표시된 HTTPS 주소와 포트를 확인하세요. 리버스 프록시를 사용한다면 설정한 공개 주소와 Host 전달을 확인하세요.")
        "owner_required" -> failure(code, "게이트웨이 주소와 소유자 권한을 확인하세요.")
        "pairing_not_open" -> failure(code, "이 주소에서 페어링을 시작하지 않았거나 시간이 지났습니다. PC의 herdr에서 beardr: Phone setup을 열어 같은 접속 경로의 새 QR이나 코드를 발급하세요.")
        "request_body_timeout" -> failure(code, "게이트웨이가 제한 시간 안에 요청을 받지 못했습니다. 네트워크와 프록시의 요청 전달 상태를 확인하세요.")
        "invalid_app_request", "invalid_device_key", "app_body_digest_mismatch" -> failure(code,
            "앱과 게이트웨이 버전을 확인하고 프록시가 요청을 바꾸지 않는지 확인하세요.")
        "app_nonce_invalid" -> failure(code, "인증 요청이 만료되었습니다. 다시 연결하세요.")
        "app_clock_skew" -> failure(code, "기기와 호스트의 시간을 확인한 뒤 다시 연결하세요.")
        "app_auth_unavailable" -> failure(code, AUTH_UNAVAILABLE)
        "push_relay_unavailable" -> failure(code, "게이트웨이에 푸시 중계가 설정되지 않았습니다.")
        "push_registration_unavailable" -> failure(code, "게이트웨이가 알림 등록을 처리할 수 없습니다.")
        "command_target_not_found", "command_target_changed" -> failure(code, "대상이 바뀌었습니다. 목록에서 pane을 다시 확인하세요.")
        "command_snapshot_failed" -> failure(code, "목록을 읽지 못해 herdr 명령을 보내지 않았습니다.")
        "invalid_command" -> failure(code, "명령이 올바르지 않습니다. 앱과 게이트웨이 버전을 확인하세요.")
        "herdr_command_unsupported" -> failure(code, "이 머신의 herdr가 이 명령을 지원하지 않아 아무것도 실행하지 않았습니다. herdr를 업데이트하세요.")
        "herdr_command_failed" -> failure(code, COMMAND_OUTCOME_UNKNOWN)
        "close_target_not_found", "close_target_changed" -> failure(code, "닫을 대상이 바뀌었습니다. 목록에서 대상을 다시 확인하세요.")
        "close_requires_herdr" -> failure(code, "이 대상은 다른 워크트리에도 영향을 줄 수 있습니다. PC의 herdr에서 직접 확인하세요.")
        "close_confirmation_required" -> failure(code, "herdr에서 별도로 확인해야 합니다. PC의 herdr에서 대상을 직접 확인하세요.")
        "close_snapshot_failed" -> failure(code, "herdr 목록을 읽지 못해 닫기 요청을 보내지 않았습니다.")
        "herdr_close_failed" -> failure(code, CLOSE_OUTCOME_UNKNOWN)
        "invalid_close_target" -> failure(code, "닫지 못했습니다. 목록에서 대상을 다시 확인하세요.")
        "invalid_search" -> failure(code, "검색어를 확인하세요. 비어 있거나 200자를 넘거나 제어 문자가 있으면 검색할 수 없습니다.")
        "search_pane_not_found" -> failure(code, "검색할 pane이 바뀌었습니다. 목록에서 pane을 다시 확인하세요.")
        "search_failed" -> failure(code, "herdr에서 출력을 읽지 못했습니다. 잠시 뒤 다시 시도하세요.")
        "image_too_large" -> failure(code, "이미지는 32 MiB 이하만 보낼 수 있습니다.")
        "invalid_image_format" -> failure(code, "지원하지 않는 이미지 형식입니다.")
        "video_too_large" -> failure(code, "영상은 200 MiB 이하만 보낼 수 있습니다.")
        "invalid_video_format" -> failure(code, "MP4, MOV, WebM만 영상으로 첨부할 수 있습니다.")
        "image_upload_timeout" -> failure(code, if (error.optString("reason") == "low_upload_rate")
            "연결이 너무 느려 영상 업로드를 중단했습니다. 더 빠른 네트워크에서 다시 시도하세요."
        else "파일을 올리는 데 시간이 너무 오래 걸렸습니다.")
        "image_upload_busy" -> failure(code, "다른 파일을 올리는 중입니다. 잠시 뒤 다시 시도하세요.")
        "image_prefix_pending" -> failure(code, "터미널 입력을 마친 뒤 파일을 다시 첨부하세요.")
        "app_rate_limited", "rate_limited", "identity_rate_limited" -> {
            val seconds = response.headers("Retry-After").singleOrNull()?.toLongOrNull()?.takeIf { it > 0 }
            GatewayFailure(code, "요청이 너무 많습니다. ${seconds?.let { "${it}초" } ?: "잠시"} 뒤 다시 시도하세요.",
                response.code, retryAfterSeconds = seconds)
        }
        "pairing_unavailable" -> failure(code, "호스트의 시간과 게이트웨이 상태 디렉터리의 권한을 확인하세요.")
        "herdr_unavailable" -> failure(code, "호스트에서 herdr 세션이 실행 중인지 확인하세요.")
        "build_unavailable" -> failure("frontend_build_missing", "호스트에서 게이트웨이 프런트엔드를 빌드하세요.")
        "remote_keybindings_unsupported" -> failure(code, "저장 머신의 키 설정 파일은 읽을 수 없습니다.")
        "path_outside_pi_directory" -> failure(code, "pi 설정 디렉터리 안의 keybindings.json 경로를 입력하세요.")
        "keybindings_read_failed" -> failure(code, "호스트에서 파일의 형식과 권한을 확인하세요.")
        else -> when {
            response.code in 300..399 -> failure("gateway_http_error", "리디렉션을 따르지 않습니다. 최종 HTTPS 주소를 입력하세요.")
            response.code == 401 -> failure("unauthenticated", REPAIR_GUIDANCE)
            response.code == 503 && stage == Stage.AUTH -> failure("app_auth_unavailable", AUTH_UNAVAILABLE)
            stage == Stage.VERSION && response.code == 404 -> failure("gateway_version_unsupported", "게이트웨이를 업데이트하세요.")
            else -> failure("gateway_http_error", "게이트웨이 주소와 호스트의 실행 상태를 확인하세요.")
        }
    }
}
