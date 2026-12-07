package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.*
import java.net.InetAddress
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

internal class PushLifecycleTest {
    @Test fun disabledHostDoesNotRequestATokenOrUseEitherEndpoint() = fixture {
        state.disable("host")
        lifecycle.sync("host", "a".repeat(32), gateway) { error("Token requested without opt-in") }
        assertEquals(0, relayServer.requestCount)
        assertEquals(0, gatewayServer.requestCount)
    }

    @Test fun rateLimitPersistsAndOnlyRetriesAnEnabledHostAfterRetryAfter() = fixture {
        relayServer.enqueue(response(429, """{"error":"registration_limited"}""").setHeader("Retry-After", "73"))
        sync()
        assertEquals(1, relayServer.requestCount)
        assertEquals(0, gatewayServer.requestCount)
        // Reload the serialized book before retrying.
        book = PushBookCodec.decode(JSONObject(PushBookCodec.encode(book).toString()))
        assertEquals(1073L, slot?.retryAt)
        assertTrue(slot?.limited == true)
        now = 1072
        sync()
        assertEquals(1, relayServer.requestCount)
        now = 1073
        queueRegistration("b")
        sync()
        assertEquals("POST", request(relayServer).method)
        assertEquals("POST", request(relayServer).method)
        assertEquals("PUT", request(gatewayServer).method)
        assertTrue(slot?.linked == true)
        state.disable("host")
        sync()
        assertEquals(2, relayServer.requestCount)
    }

    @Test fun tokenChangePatchesThenGatewayNeedsRegistrationReplacesOnlyThatHost() = fixture {
        queueRegistration("b")
        sync()
        request(relayServer); request(gatewayServer)
        relayServer.enqueue(response(204))
        gatewayServer.enqueue(response(200, """{"state":"linked"}"""))
        sync("rotated")
        val patch = request(relayServer)
        assertEquals("PATCH", patch.method)
        assertEquals("Bearer ${"d".repeat(64)}", patch.getHeader("Authorization"))
        assertEquals("rotated", JSONObject(patch.body.readUtf8()).getString("fcm_token"))
        assertEquals("GET", request(gatewayServer).method)
        gatewayServer.enqueue(response(200, """{"state":"needs_registration"}"""))
        queueRegistration("e")
        sync("rotated")
        assertEquals("GET", request(gatewayServer).method)
        val put = request(gatewayServer)
        assertEquals("PUT", put.method)
        assertEquals(AppSignature.PUSH, put.path)
        val body = JSONObject(put.body.readUtf8())
        assertEquals(setOf("registration_id", "send_token", "auth", "p256dh"), body.keys().asSequence().toSet())
        assertEquals("e".repeat(32), body.getString("registration_id"))
    }

    @Test fun structuredRelayRemovalReregistersButAnOrdinaryUnauthorizedResponseDoesNot() = fixture {
        queueRegistration("b")
        sync()
        request(relayServer); request(gatewayServer)
        relayServer.enqueue(response(401, """{"error":"invalid_token"}"""))
        sync("new")
        assertEquals("PATCH", request(relayServer).method)
        assertEquals("b".repeat(32), slot?.registration?.relay?.id)
        now += 60
        relayServer.enqueue(response(401, """{"error":"invalid_token"}""").setHeader("WWW-Authenticate", "Bearer"))
        queueRegistration("e")
        sync("new")
        assertEquals("PATCH", request(relayServer).method)
        assertEquals("POST", request(relayServer).method)
        assertEquals("e".repeat(32), slot?.registration?.relay?.id)
    }

    @Test fun disablingDuringRelayPostNeverLinksAndKeepsOnlyManagementTokenOnFailedCleanup() = fixture {
        relayServer.enqueue(receipt("b").setBodyDelay(500, TimeUnit.MILLISECONDS))
        val work = launchSync()
        assertEquals("POST", request(relayServer).method)
        state.disable("host")
        work.join()
        assertNull(slot)
        assertEquals(0, gatewayServer.requestCount)
        relayServer.enqueue(response(503))
        lifecycle.cleanup()
        assertEquals("DELETE", request(relayServer).method)
        assertEquals(mapOf("d".repeat(64) to 1900L), book.cleanup)
        assertFalse(PushBookCodec.encode(book).toString().contains("c".repeat(64)))
        now = 1900
        relayServer.enqueue(response(204))
        lifecycle.cleanup()
        assertTrue(book.cleanup.isEmpty())
    }

    @Test fun removalDuringGatewayPutCannotPublishAStaleRegistration() = fixture {
        relayServer.enqueue(receipt("b"))
        gatewayServer.enqueue(response(204).setHeadersDelay(500, TimeUnit.MILLISECONDS))
        val work = launchSync()
        assertEquals("PUT", request(gatewayServer).method)
        state.disable("host")
        gatewayServer.enqueue(response(204))
        relayServer.enqueue(response(204))
        lifecycle.serialized("host") { gateway.delete() }
        lifecycle.cleanup()
        work.join()
        assertEquals("DELETE", request(gatewayServer).method)
        assertNull(slot)
        assertTrue(book.cleanup.isEmpty())
    }

    private fun fixture(block: suspend Fixture.() -> Unit) {
        MockWebServer().use { relay -> MockWebServer().use { gateway -> runBlocking { Fixture(relay, gateway, this).block() } } }
    }

    private class Fixture(val relayServer: MockWebServer, val gatewayServer: MockWebServer, val scope: kotlinx.coroutines.CoroutineScope) {
        var now = 1000L
        var book = PushBook()
        val state = PushState({ book }, { book = it })
        private val seedId = "a".repeat(32)
        val slot get() = state.snapshot().slots["host"]
        private val cert = HeldCertificate.Builder().addSubjectAlternativeName("localhost").build()
        private val tls = HandshakeCertificates.Builder().heldCertificate(cert).build()
        private val trust = HandshakeCertificates.Builder().addTrustedCertificate(cert.certificate).build()
        private val client = OkHttpClient.Builder().sslSocketFactory(trust.sslSocketFactory(), trust.trustManager).build()
        private val relay: HttpPushRelay
        private val host: HostIdentity
        private val gatewayClient: Gateway
        val gateway: GatewayPushTransport
        val lifecycle: PushLifecycle
        init {
            for (server in listOf(relayServer, gatewayServer)) {
                server.useHttps(tls.sslSocketFactory(), false)
                server.start(InetAddress.getLoopbackAddress(), 0)
            }
            relay = HttpPushRelay(relayServer.url("/"), client)
            host = checkNotNull(HostIdentity.parse(gatewayServer.url("/").toString()))
            val auth = object : GatewayAuth {
                override fun restore() = Unit
                override fun pair(input: PairingInput, send: (Request) -> Response) = error("Unexpected pairing")
                override fun checkSession(body: JSONObject) = Unit
                override fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response {
                    val route = AppSignature.route(request.method, request.url.encodedPath)
                    assertEquals("beardr-app-http-v1", route.tag)
                    return proceed(request)
                }
            }
            gatewayClient = Gateway(host, auth, client)
            gateway = GatewayPushTransport(gatewayClient)
            lifecycle = PushLifecycle(state, relay, { now })
            state.enable("host", seedId)
        }
        suspend fun sync(token: String = "initial") = lifecycle.sync("host", seedId, gateway) { token }
        fun launchSync() = scope.launch(Dispatchers.IO) { sync() }
        fun request(server: MockWebServer): RecordedRequest = checkNotNull(server.takeRequest(5, TimeUnit.SECONDS))
        fun response(code: Int, value: String = "") = MockResponse().setResponseCode(code).setBody(value)
        fun receipt(id: String) = response(201, JSONObject().put("registration_id", id.repeat(32))
            .put("send_token", "c".repeat(64)).put("manage_token", "d".repeat(64)).toString())
        fun queueRegistration(id: String) { relayServer.enqueue(receipt(id)); gatewayServer.enqueue(response(204)) }
    }
}
