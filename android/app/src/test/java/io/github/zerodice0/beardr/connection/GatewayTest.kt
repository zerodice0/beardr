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
            next("[]"); next("[]")
            val input = if (field == "secret") Pairing.scan("${host.origin}/#pair=$value")!! else Pairing.manual(host.origin, value)!!
            val diagnostics = mutableListOf<Diagnostic>()
            assertEquals(emptyList<Pane>(), gateway.list(input, diagnostics::add))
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
        val session = gateway.attach(Pane("host", "pane", "test"), 80, 24, object : Gateway.Session.Callbacks {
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
}
