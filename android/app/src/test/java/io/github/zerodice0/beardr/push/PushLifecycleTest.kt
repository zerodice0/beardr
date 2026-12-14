package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.*
import java.net.InetAddress
import java.net.UnknownHostException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import okhttp3.Dns
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.mockwebserver.SocketPolicy
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

internal class PushLifecycleTest {
    @Test fun newAndAlreadyStandardLinksDoNotRequestLiveDelivery() = fixture {
        gatewayServer.enqueue(response(200, """{"state":"none","live_updates":false}"""))
        relayServer.enqueue(receipt("b"))
        gatewayServer.enqueue(response(204))
        sync()
        assertEquals("GET", request(gatewayServer).method)
        assertFalse(JSONObject(request(gatewayServer).body.readUtf8()).has("live_updates"))
        for (status in listOf("""{"state":"linked","live_updates":false}""", """{"state":"linked"}""")) {
            gatewayServer.enqueue(response(200, status))
            sync()
            assertEquals("GET", request(gatewayServer).method)
            assertNull(gatewayServer.takeRequest(10, TimeUnit.MILLISECONDS))
        }
        assertEquals(1, relayServer.requestCount)
    }

    @Test fun liveLinkMigratesOnUpgradeWithoutRotatingRegistrationAndRetriesAfterFailure() = fixture {
        queueRegistration("b")
        sync()
        assertEquals("GET", request(gatewayServer).method)
        val original = request(gatewayServer).body.readUtf8()
        assertFalse(JSONObject(original).has("live_updates")) // also accepted by older gateways
        val oldBook = PushBookCodec.encode(book)
        oldBook.getJSONObject("slots").getJSONObject("host").apply {
            put("checkedAt", remove("standardDeliveryCheckedAt"))
        }
        book = PushBookCodec.decode(oldBook)
        val legacyStatus = """{"state":"linked","live_updates":true,"retry_at":2000}"""
        gatewayServer.enqueue(response(200, legacyStatus))
        gatewayServer.enqueue(response(502))
        sync(recentCheckOk = true)
        assertEquals("GET", request(gatewayServer).method)
        assertEquals(original, request(gatewayServer).body.readUtf8())
        val retry = checkNotNull(slot).retryAt
        assertTrue(retry > now)
        restart()
        sync(recentCheckOk = true)
        assertNull(gatewayServer.takeRequest(10, TimeUnit.MILLISECONDS))
        now = retry
        gatewayServer.enqueue(response(200, legacyStatus))
        gatewayServer.enqueue(response(204))
        sync(recentCheckOk = true)
        assertEquals("GET", request(gatewayServer).method)
        assertEquals(original, request(gatewayServer).body.readUtf8())
        assertEquals(2000L, slot?.sendRetryAt)
        assertEquals(1, relayServer.requestCount)
        restart()
        sync(recentCheckOk = true)
        assertNull(gatewayServer.takeRequest(10, TimeUnit.MILLISECONDS))
    }

    @Test fun legacyStateEventsRejectOutOfOrderDeliveryEvenAfterRestart() = fixture {
        queueRegistration("b")
        sync()
        val chronology = mutableListOf<String?>()
        fun message(status: String, offset: Long) = PushMessage.parse(JSONObject().apply {
            put("title", "test"); put("body", "status"); put("tag", "local/test")
            put("machine_id", "local"); put("pane_id", "test"); put("host_id", seedId)
            put("sent_at", now); put("nonce", offset.toString().padStart(32, '0'))
            put("state", status); put("changed_us", now * 1_000_000 + offset)
        }.toString().encodeToByteArray(), seedId, now)
        fun deliver(status: String, offset: Long) {
            val message = message(status, offset)
            state.accept("host", slot!!, message, now) { chronology += message.state }
        }
        deliver("working", 1)
        deliver("blocked", 2)
        deliver("done", 4)
        restart()
        deliver("working", 3)
        deliver("working", 5)
        deliver("cancel", 6)
        assertEquals(listOf("working", "blocked", "done", "working", "cancel"), chronology)
        assertThrows(IllegalArgumentException::class.java) { message("unexpected", 7) }
    }

    @Test fun disabledHostDoesNotRequestATokenOrUseEitherEndpoint() = fixture {
        state.disable("host")
        lifecycle.sync("host", "a".repeat(32), gateway) { error("Token requested without opt-in") }
        assertEquals(0, relayServer.requestCount)
        assertEquals(0, gatewayServer.requestCount)
    }

    @Test fun gatewayMustSupportPushBeforeRequestingFcmOrPostingToRelay() = fixture {
        val causes = listOf(
            Triple(503, "push_relay_unavailable", PushBlock.RELAY_UNAVAILABLE),
            Triple(401, "unauthenticated", PushBlock.DEVICE_REVOKED),
            Triple(404, "", PushBlock.UNSUPPORTED),
            Triple(405, "", PushBlock.UNSUPPORTED),
        )
        for ((code, reason, expected) in causes) {
            state.disable("host")
            state.enable("host", seedId)
            gatewayServer.enqueue(errorResponse(code, reason))
            lifecycle.sync("host", seedId, gateway) { error("Token requested for an unavailable gateway") }
            assertEquals("GET", request(gatewayServer).method)
            restart()
            assertEquals(expected, slot?.block)
            assertNull(slot?.jobDueAt())
            now += 86_400
            sync()
            assertNull(gatewayServer.takeRequest(10, TimeUnit.MILLISECONDS))
        }
        assertEquals(0, relayServer.requestCount)
    }

    @Test fun temporaryGatewayErrorsUsePersistedBoundedExponentialBackoff() = fixture {
        for (delay in listOf(60L, 120L, 240L, 480L, 960L, 1920L, 3600L, 3600L)) {
            gatewayServer.enqueue(response(502))
            sync()
            restart()
            assertEquals(now + delay, slot?.retryAt)
            assertNull(slot?.block)
            now += delay - 1
            sync()
            now++
        }
        assertEquals(8, gatewayServer.requestCount)
        assertEquals(0, relayServer.requestCount)
    }

    @Test fun uncertainGatewayAuthAndStorageFailuresRemainRetryable() = fixture {
        val errors = listOf(errorResponse(401, "app_nonce_invalid"), errorResponse(401, "app_clock_skew"),
            errorResponse(503, "push_registration_unavailable"), response(401),
            response(401).setHeader("WWW-Authenticate", "Beardr"), response(401, """{"error":{"code":"unauthenticated"}}"""))
        for ((index, failure) in errors.withIndex()) {
            gatewayServer.enqueue(failure)
            lifecycle.sync("host", seedId, gateway) { error("Token requested for an unavailable gateway") }
            restart()
            assertNull(slot?.block)
            val due = now + (60L shl index)
            assertEquals(due, slot?.jobDueAt())
            now = due
        }
        assertEquals(0, relayServer.requestCount)
    }

    @Test fun dnsFailureBeforePostUsesOrdinaryBackoffAndReconnectReleasesIt() = fixture {
        val noDns = client.newBuilder().dns(object : Dns {
            override fun lookup(hostname: String): List<InetAddress> = throw UnknownHostException(hostname)
        }).build()
        val offline = PushLifecycle(state, HttpPushRelay(relayServer.url("/"), noDns), { now }, jitter = { it })
        queueStatus()
        offline.sync("host", seedId, gateway) { "initial" }
        restart()
        assertEquals(1060L, slot?.retryAt)
        assertFalse(slot?.postUncertain == true)
        assertEquals(0, relayServer.requestCount)
        queueRegistration("b")
        sync(recentCheckOk = true, connected = true)
        assertTrue(slot?.linked == true)
        assertEquals(1, relayServer.requestCount)
    }

    @Test fun structuredWorkerErrorUsesOrdinaryBackoffButIncompleteReceiptKeepsTheHold() = fixture {
        queueStatus()
        relayServer.enqueue(response(503, """{"error":"storage_unavailable"}"""))
        sync()
        restart()
        assertEquals(1060L, slot?.retryAt)
        assertFalse(slot?.postUncertain == true)
        queueStatus()
        relayServer.enqueue(response(201, "{}"))
        sync(connected = true)
        restart()
        assertEquals(87_400L, slot?.retryAt)
        assertTrue(slot?.postUncertain == true)
    }

    @Test fun successfulConnectionSkipsOrdinaryBackoffEvenAfterRecentLinkedCheck() = fixture {
        queueRegistration("b")
        sync()
        gatewayServer.enqueue(response(502))
        sync()
        restart()
        queueStatus("linked")
        sync(recentCheckOk = true, connected = true)
        assertEquals(4, gatewayServer.requestCount)
        assertEquals(1, relayServer.requestCount)
        assertEquals(0L, slot?.retryAt)
    }

    @Test fun lostPostResponseDoesNotConsumeAnotherRegistrationUntilTheNextDay() = fixture {
        queueStatus()
        relayServer.enqueue(receipt("b").setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST))
        sync()
        assertEquals("POST", request(relayServer).method)
        restart()
        assertEquals(87400L, slot?.retryAt)
        assertTrue(slot?.postUncertain == true)
        now += 3600
        sync(connected = true)
        assertEquals(1, gatewayServer.requestCount)
        assertEquals(1, relayServer.requestCount)
        now = 87400
        queueRegistration("e")
        sync()
        assertEquals(2, relayServer.requestCount)
        assertTrue(slot?.linked == true)
    }

    @Test fun rateLimitPersistsAndOnlyRetriesAnEnabledHostAfterRetryAfter() = fixture {
        queueStatus()
        relayServer.enqueue(response(429, """{"error":"registration_limited"}""").setHeader("Retry-After", "73"))
        sync()
        assertEquals(1, relayServer.requestCount)
        assertEquals("GET", request(gatewayServer).method)
        restart()
        assertEquals(1073L, slot?.retryAt)
        assertTrue(slot?.limited == true)
        now = 1072
        sync(connected = true)
        assertEquals(1, gatewayServer.requestCount)
        assertEquals(1, relayServer.requestCount)
        now = 1073
        queueRegistration("b")
        sync()
        assertEquals("POST", request(relayServer).method)
        assertEquals("POST", request(relayServer).method)
        assertEquals("GET", request(gatewayServer).method)
        assertEquals("PUT", request(gatewayServer).method)
        assertTrue(slot?.linked == true)
        state.disable("host")
        sync()
        assertEquals(2, relayServer.requestCount)
    }

    @Test fun tokenChangePatchesAndGatewayNeedsRegistrationReplacesOnlyThatHost() = fixture {
        queueRegistration("b")
        sync()
        request(relayServer); request(gatewayServer); request(gatewayServer)
        relayServer.enqueue(response(204))
        queueStatus("linked")
        sync("rotated")
        val patch = request(relayServer)
        assertEquals("PATCH", patch.method)
        assertEquals("Bearer ${"d".repeat(64)}", patch.getHeader("Authorization"))
        assertEquals("rotated", JSONObject(patch.body.readUtf8()).getString("fcm_token"))
        assertEquals("GET", request(gatewayServer).method)
        queueRegistration("e", "needs_registration")
        sync("rotated")
        assertEquals("GET", request(gatewayServer).method)
        val put = request(gatewayServer)
        assertEquals("PUT", put.method)
        assertEquals(AppSignature.PUSH, put.path)
        val body = JSONObject(put.body.readUtf8())
        assertEquals(setOf("registration_id", "send_token", "auth", "p256dh"), body.keys().asSequence().toSet())
        assertEquals("e".repeat(32), body.getString("registration_id"))
    }

    @Test fun linkedSendRetryTimeDoesNotReregisterAndIgnoresPastOrInvalidValues() = fixture {
        queueRegistration("b")
        sync()
        for ((value, expected) in listOf("1200" to 1200L, "1000" to null, "999" to null, "\"1200\"" to null,
            "1200.5" to null, "{}" to null, "null" to null)) {
            queueStatus("linked", value)
            sync()
            restart()
            assertTrue(slot?.linked == true)
            assertEquals(expected, slot?.sendRetryAt)
            assertNull(slot?.jobDueAt())
        }
        assertEquals(1, relayServer.requestCount)
    }

    @Test fun reconnectUsesRecentStatusButTokenRotationStillSynchronizes() = fixture {
        queueRegistration("b")
        sync()
        restart()
        now += 899
        sync(recentCheckOk = true)
        assertEquals(2, gatewayServer.requestCount)
        relayServer.enqueue(response(204))
        queueStatus("linked")
        sync("rotated")
        assertEquals(3, gatewayServer.requestCount)
        assertEquals(2, relayServer.requestCount)
        now += 900
        queueStatus("linked")
        sync("rotated", recentCheckOk = true)
        assertEquals(4, gatewayServer.requestCount)
    }

    @Test fun structuredRelayRemovalReregistersButAnOrdinaryUnauthorizedResponseDoesNot() = fixture {
        queueRegistration("b")
        sync()
        request(relayServer)
        queueStatus("linked")
        relayServer.enqueue(response(401, """{"error":"invalid_token"}"""))
        sync("new")
        assertEquals("PATCH", request(relayServer).method)
        assertEquals("b".repeat(32), slot?.registration?.relay?.id)
        now += 60
        relayServer.enqueue(response(401, """{"error":"invalid_token"}""").setHeader("WWW-Authenticate", "Bearer"))
        queueRegistration("e", "linked")
        sync("new")
        assertEquals("PATCH", request(relayServer).method)
        assertEquals("POST", request(relayServer).method)
        assertEquals("e".repeat(32), slot?.registration?.relay?.id)
    }

    @Test fun disablingDuringRelayPostNeverLinksAndKeepsOnlyManagementTokenOnFailedCleanup() = fixture {
        queueStatus()
        relayServer.enqueue(receipt("b").setBodyDelay(500, TimeUnit.MILLISECONDS))
        val work = launchSync()
        assertEquals("POST", request(relayServer).method)
        state.disable("host")
        work.join()
        assertNull(slot)
        assertEquals(1, gatewayServer.requestCount)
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
        queueStatus()
        relayServer.enqueue(receipt("b"))
        gatewayServer.enqueue(response(204).setHeadersDelay(500, TimeUnit.MILLISECONDS))
        val work = launchSync()
        assertEquals("GET", request(gatewayServer).method)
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
        val seedId = "a".repeat(32)
        val slot get() = state.snapshot().slots["host"]
        private val cert = HeldCertificate.Builder().addSubjectAlternativeName("localhost").build()
        private val tls = HandshakeCertificates.Builder().heldCertificate(cert).build()
        private val trust = HandshakeCertificates.Builder().addTrustedCertificate(cert.certificate).build()
        val client = OkHttpClient.Builder().sslSocketFactory(trust.sslSocketFactory(), trust.trustManager).build()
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
            lifecycle = PushLifecycle(state, relay, { now }, jitter = { it })
            state.enable("host", seedId)
        }
        suspend fun sync(token: String = "initial", recentCheckOk: Boolean = false, connected: Boolean = false) =
            lifecycle.sync("host", seedId, gateway, recentCheckOk, connected) { token }
        fun restart() { book = PushBookCodec.decode(JSONObject(PushBookCodec.encode(book).toString())) }
        fun launchSync() = scope.launch(Dispatchers.IO) { sync() }
        fun request(server: MockWebServer): RecordedRequest = checkNotNull(server.takeRequest(5, TimeUnit.SECONDS))
        fun response(code: Int, value: String = "") = MockResponse().setResponseCode(code).setBody(value)
        fun errorResponse(status: Int, code: String) = response(status, """{"error":{"code":"$code"}}""")
            .apply { if (status == 401) setHeader("WWW-Authenticate", "Beardr") }
        fun receipt(id: String) = response(201, JSONObject().put("registration_id", id.repeat(32))
            .put("send_token", "c".repeat(64)).put("manage_token", "d".repeat(64)).toString())
        fun queueStatus(state: String = "none", retryAt: String? = null) {
            gatewayServer.enqueue(response(200, """{"state":"$state"${retryAt?.let { """, "retry_at":$it""" }.orEmpty()}}"""))
        }
        fun queueRegistration(id: String, previousState: String = "none") {
            queueStatus(previousState)
            relayServer.enqueue(receipt(id))
            gatewayServer.enqueue(response(204))
        }
    }
}
