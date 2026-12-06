package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.storage.CredentialStore
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeUnit.SECONDS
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
        private val trusted = HandshakeCertificates.Builder().addTrustedCertificate(cert.certificate).build()
        val gateway = Gateway(host, WebCookieAuth(host, store), OkHttpClient.Builder()
            .sslSocketFactory(trusted.sslSocketFactory(), trusted.trustManager).build())

        fun next(body: String, status: Int = 200) { server.enqueue(MockResponse().setResponseCode(status).setBody(body)) }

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
            assertEquals(listOf(Pane("local", "t1", "test", "w1:p1")), gateway.list(input, diagnostics::add))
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
