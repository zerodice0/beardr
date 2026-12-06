package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.storage.CredentialStore
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeUnit.SECONDS
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class GatewayTest {
    private class Fixture(val server: MockWebServer, cert: HeldCertificate) {
        val host = HostIdentity.parse(server.url("/").toString().trimEnd('/').replace("http:", "https:"))!!
        private var saved: String? = null
        private val store = object : CredentialStore {
            override fun save(host: HostIdentity, value: String) { saved = value }
            override fun load(host: HostIdentity) = saved
        }
        private val auth = WebCookieAuth(host, store)
        private val trusted = HandshakeCertificates.Builder().addTrustedCertificate(cert.certificate).build()
        val gateway = Gateway(host, auth, OkHttpClient.Builder()
            .sslSocketFactory(trusted.sslSocketFactory(), trusted.trustManager).build())

        fun next(body: String, status: Int = 200) { server.enqueue(MockResponse().setResponseCode(status).setBody(body)) }
        suspend fun saveCookie(value: String) {
            store.save(host, value)
            auth.restore()
        }

        companion object {
            fun run(block: suspend Fixture.() -> Unit) = MockWebServer().use { server ->
                // Build the origin only after installing the fixture TLS socket factory.
                val cert = HeldCertificate.Builder().addSubjectAlternativeName("localhost").build()
                server.useHttps(HandshakeCertificates.Builder().heldCertificate(cert).build().sslSocketFactory(), false)
                val fixture = Fixture(server, cert)
                fixture.gateway.use { runBlocking { fixture.block() } }
            }
        }
    }

    @Test fun pairingKeepsQrAndManualCredentialsSeparate() {
        for ((field, value) in listOf("secret" to "AAECAwQFBgcICQoLDA0ODw", "code" to "012345")) Fixture.run {
            server.enqueue(MockResponse().setHeader("Set-Cookie", "__Host-beardr_device=${"T".repeat(43)}; Secure"))
            next("""{"role":"device"}""")
            next("""{"id":"${"a".repeat(64)}"}""")
            next("""[{"host":{"id":"local"},"paneId":"w1:p1","terminalId":"t1","label":"test"}]""")
            next("""[{"id":"local","status":"local","stale":false}]""")
            val input = if (field == "secret") Pairing.scan("${host.origin}/#pair=$value")!! else Pairing.manual(host.origin, value)!!
            val diagnostics = mutableListOf<Diagnostic>()
            assertEquals(listOf(Pane("local", "t1", "test", "w1:p1", hostStatus = "local")), gateway.list(input, diagnostics::add))
            assertEquals(Stage.entries, diagnostics.map { it.stage })
            val request = server.takeRequest(2, SECONDS)!!
            assertEquals("/api/devices/pair", request.path)
            assertNull(request.getHeader("Cookie"))
            val body = JSONObject(request.body.readUtf8())
            assertEquals(value, body.getString(field))
            assertFalse(body.has(if (field == "code") "secret" else "code"))
            assertTrue(server.takeRequest(2, SECONDS)!!.getHeader("Cookie")!!.startsWith("__Host-beardr_device="))
        }
    }

    @Test fun keybindingsReusePairedOriginAndPreserveRemoteError() = Fixture.run {
        val path = "~/.pi/agent/team keys/keybindings.json"
        saveCookie("T".repeat(43))
        next("""{"text":"{}"}""")
        assertEquals("{}", gateway.readKeybindings("local", path))
        val request = server.takeRequest(2, SECONDS)!!
        assertEquals("/api/keybindings", request.requestUrl!!.encodedPath)
        assertEquals("local", request.requestUrl!!.queryParameter("hostId"))
        assertEquals(path, request.requestUrl!!.queryParameter("path"))
        assertEquals(host.origin, request.getHeader("Origin"))
        assertEquals("__Host-beardr_device=${"T".repeat(43)}", request.getHeader("Cookie"))

        next("""{"text":null}""")
        assertNull(gateway.readKeybindings("ssh:test", null))
        assertNull(server.takeRequest(2, SECONDS)!!.requestUrl!!.queryParameter("path"))
        next("""{"error":{"code":"remote_keybindings_unsupported"}}""", 403)
        val error = runCatching { gateway.readKeybindings("ssh:test", path) }.exceptionOrNull() as GatewayFailure
        assertEquals("remote_keybindings_unsupported", error.code)
    }

    @Test fun marksOnlyConfirmedHostsSelectableWithoutReorderingPanes() = Fixture.run {
        server.enqueue(MockResponse().setHeader("Set-Cookie", "__Host-beardr_device=${"T".repeat(43)}; Secure"))
        next("""{"role":"device"}""")
        next("""{"id":"${"a".repeat(64)}"}""")
        val order = listOf("local", "ssh:stale", "ssh:unknown", "ssh:offline", "ssh:second", "ssh:first")
        next(order.joinToString(prefix = "[", postfix = "]") { hostId ->
            """{"host":{"id":"$hostId"},"paneId":"w1:p1","terminalId":"t1","label":"test"}"""
        })
        next("""[
            {"id":"local","status":"local_unavailable","stale":false},
            {"id":"ssh:stale","status":"connected","stale":true},
            {"id":"ssh:offline","status":"unavailable","stale":false},
            {"id":"ssh:first","status":"connected","stale":false},
            {"id":"ssh:second","status":"connected","stale":false}
        ]""")
        val panes = gateway.list(Pairing.manual(host.origin, "012345")!!) {}
        assertEquals(order, panes.map { it.host })
        assertEquals(listOf("ssh:second", "ssh:first"), panes.filter { it.selectable }.map { it.host })
    }

    @Test fun diagnosesUnknownStatusAndKnownCredentialErrorAtAuthentication() {
        Fixture.run {
            next("opaque peer text", 502)
            next("""{"error":{"code":"invalid_qr_secret"}}""", 401)
            val qr = Pairing.scan("${host.origin}/#pair=AAECAwQFBgcICQoLDA0ODw")!!
            for ((status, code) in listOf(502 to "gateway_http_error", 401 to "invalid_qr_secret")) {
                val observed = mutableListOf<Diagnostic>()
                assertEquals(code, (runCatching { gateway.list(qr, observed::add) }.exceptionOrNull() as GatewayFailure).code)
                assertEquals(listOf(Stage.DNS, Stage.TCP, Stage.TLS, Stage.AUTH), observed.map { it.stage })
                assertEquals(status, observed.last().httpStatus)
            }
        }
    }

    @Test fun sessionAcknowledgesConsumedOutputAndSerializesInputUntilExit() = Fixture.run {
        val messages = LinkedBlockingQueue<JSONObject>()
        val peer = LinkedBlockingQueue<WebSocket>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { peer.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { messages.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        val statuses = LinkedBlockingQueue<String>()
        val consumers = LinkedBlockingQueue<() -> Unit>()
        val session = gateway.attach(Pane("host", "terminal", "test", "pane"), 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
                if (snapshot && bytes.decodeToString() == "a") consumers.add(consume)
            }
            override fun status(code: String, guidance: String) { statuses.add(code) }
        })
        session.use {
            fun frame() = messages.poll(2, SECONDS) ?: error("No client frame")
            val socket = peer.poll(2, SECONDS)!!
            assertEquals("attach", frame().getString("type"))
            socket.send("""{"type":"snapshot","data":"YQ==","offset":1}""")
            val consume = consumers.poll(2, SECONDS)!!
            assertNull(messages.poll(100, TimeUnit.MILLISECONDS))
            consume()
            assertEquals(1L, frame().getLong("offset"))
            socket.send("""{"type":"input-ready"}""")
            assertEquals("WS_READY", statuses.poll(2, SECONDS))
            assertEquals("resize", frame().getString("type"))
            session.text("first"); session.text("second")
            val first = frame()
            assertEquals("first", first.getString("data"))
            assertNull(messages.poll(100, TimeUnit.MILLISECONDS))
            socket.send("""{"type":"input-accepted","id":${first.getLong("id")}}""")
            assertEquals("second", frame().getString("data"))
            socket.send("""{"type":"pty-exit"}""")
            assertEquals("WS_ENDED", statuses.poll(2, SECONDS))
            assertTrue(session.isClosed())
        }
    }

    @Test fun scrollPositionAndBottomReportAuthoritativeOffsetsInOrder() = Fixture.run {
        val frames = LinkedBlockingQueue<JSONObject>()
        val sockets = LinkedBlockingQueue<WebSocket>()
        val offsets = LinkedBlockingQueue<Long>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        gateway.attach(Pane("local", "terminal", "test", "pane"), 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = consume()
            override fun status(code: String, guidance: String) = Unit
            override fun scrollOffset(offset: Long) { offsets.add(offset) }
        }).use { session ->
            fun frame() = frames.poll(2, SECONDS) ?: error("No client frame")
            val socket = sockets.poll(2, SECONDS)!!
            assertEquals("attach", frame().getString("type"))
            socket.send("""{"type":"snapshot","data":"","offset":0}""")
            assertEquals("pty-ack", frame().getString("type"))
            socket.send("""{"type":"input-ready"}""")
            assertEquals("resize", frame().getString("type"))
            session.scrollPosition()
            val initial = frame()
            assertEquals("position", initial.getJSONObject("scroll").getString("action"))
            session.scroll(2, 3, 4)
            session.scrollPosition()
            session.scrollPosition()
            session.scrollBottom()
            socket.send("""{"type":"input-accepted","id":${initial.getLong("id")},"offsetFromBottom":0}""")
            assertEquals(0L, offsets.poll(2, SECONDS))
            val wheel = frame()
            assertEquals("wheel", wheel.getJSONObject("scroll").getString("action"))
            socket.send("""{"type":"input-accepted","id":${wheel.getLong("id")}}""")
            for ((action, offset) in listOf("position" to 12L, "bottom" to 0L)) {
                val request = frame()
                assertEquals(action, request.getJSONObject("scroll").getString("action"))
                socket.send("""{"type":"input-accepted","id":${request.getLong("id")},"offsetFromBottom":$offset}""")
                assertEquals(offset, offsets.poll(2, SECONDS))
            }
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
        }
    }

    @Test fun disconnectReleasesPaneBeforeClosingWebSocket() = Fixture.run {
        val events = LinkedBlockingQueue<String>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                events.add(JSONObject(text).getString("type"))
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                events.add("close:$code")
                webSocket.close(code, null)
            }
        }))
        val ended = LinkedBlockingQueue<String>()
        gateway.attach(Pane("local", "terminal", "test", "pane"), 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = Unit
            override fun status(code: String, guidance: String) { ended.add(code) }
        }).use { session ->
            assertEquals("attach", events.poll(2, SECONDS))
            session.disconnect()
            session.disconnect()
            assertTrue(session.isClosed())
            assertEquals("detach", events.poll(2, SECONDS))
            assertEquals("close:1000", events.poll(2, SECONDS))
            assertNull(ended.poll(100, TimeUnit.MILLISECONDS))
        }
    }

    @Test fun reportsSafeGatewayStreamErrorsAndRevokedSession() = Fixture.run {
        for (code in listOf("attach_busy", "pane_not_found", "machine_auth_required", "unauthenticated", "unknown-secret")) {
            server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (code == "unauthenticated") webSocket.close(1008, code)
                    else webSocket.send("""{"type":"error","code":"$code"}""")
                }
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
            }))
            val ended = LinkedBlockingQueue<Pair<String, String>>()
            gateway.attach(Pane("local", "t1", "test", "w1:p1"), 80, 24, object : Gateway.Session.Callbacks {
                override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = Unit
                override fun status(code: String, guidance: String) = Unit
                override fun ended(code: String, guidance: String) { ended.add(code to guidance) }
            }).use { session ->
                val (actual, guidance) = ended.poll(2, SECONDS) ?: error("No terminal status")
                assertEquals(if (code == "unknown-secret") "WS_GATEWAY_ERROR" else code, actual)
                assertFalse(guidance.contains("unknown-secret"))
                if (code == "unauthenticated") assertTrue(guidance.contains("다시 페어링"))
                assertTrue(session.isClosed())
            }
        }
    }

    @Test fun uploadsAnImageForTheAttachedPaneBeforeSendingNewInput() = Fixture.run {
        val cookie = "T".repeat(43)
        val token = "I".repeat(32)
        saveCookie(cookie)
        val ready = LinkedBlockingQueue<Boolean>()
        val frames = LinkedBlockingQueue<JSONObject>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                val frame = JSONObject(text)
                frames.add(frame)
                if (frame.getString("type") == "attach") {
                    webSocket.send("""{"type":"snapshot","data":"","offset":0}""")
                    webSocket.send("""{"type":"input-ready","imageToken":"$token"}""")
                }
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        server.enqueue(MockResponse().setBody("""{"usedFallback":true}""").setBodyDelay(400, TimeUnit.MILLISECONDS))
        val pane = Pane("local", "t1", "test", "w1:p1")
        val bytes = byteArrayOf(1, 2, 3)
        gateway.attach(pane, 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) { consume() }
            override fun status(code: String, guidance: String) = Unit
            override fun inputReady(canAttachImage: Boolean) { ready.add(canAttachImage) }
        }).use { session ->
            assertEquals("/api/ws", server.takeRequest(2, SECONDS)?.path)
            assertEquals(true, ready.poll(2, SECONDS))
            assertEquals("attach", frames.poll(2, SECONDS)?.getString("type"))
            assertEquals("pty-ack", frames.poll(2, SECONDS)?.getString("type"))
            assertEquals("resize", frames.poll(2, SECONDS)?.getString("type"))
            coroutineScope {
                val upload = async(start = CoroutineStart.UNDISPATCHED) { gateway.attachImage(pane, session, bytes) }
                val request = requireNotNull(server.takeRequest(2, SECONDS))
                assertEquals("POST", request.method)
                assertEquals("/api/pane/image?hostId=local&terminalId=t1", request.path)
                assertEquals("__Host-beardr_device=$cookie", request.getHeader("Cookie"))
                assertEquals(token, request.getHeader("X-Beardr-Image-Token"))
                assertArrayEquals(bytes, request.body.readByteArray())
                session.text("next")
                assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
                assertTrue(upload.await())
                assertEquals("next", frames.poll(2, SECONDS)?.getString("data"))
            }
        }
    }

    @Test fun reportsRemainingAttemptsAndNumericRetryAfter() = Fixture.run {
        next("""{"error":{"code":"invalid_code","attemptsRemaining":2}}""", 401)
        server.enqueue(MockResponse().setResponseCode(429).setHeader("Retry-After", "5")
            .setBody("""{"error":{"code":"rate_limited"}}"""))
        val input = Pairing.manual(host.origin, "012345")!!
        for (expected in listOf("2회", "5초")) {
            val failure = runCatching { gateway.list(input) {} }.exceptionOrNull() as GatewayFailure
            assertTrue(failure.guidance.contains(expected))
        }
    }
}
