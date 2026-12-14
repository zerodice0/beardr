package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.GraphicsResult
import io.github.zerodice0.beardr.HerdrAction
import io.github.zerodice0.beardr.HerdrTarget
import io.github.zerodice0.beardr.HostConnection
import io.github.zerodice0.beardr.savedHostFor
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.storage.StoredCredential
import io.github.zerodice0.beardr.HerdrKeyCache
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketAddress
import java.nio.ByteBuffer
import java.nio.ByteOrder
import javax.net.SocketFactory
import java.security.KeyFactory
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.Signature
import java.security.spec.X509EncodedKeySpec
import java.util.Base64
import io.github.zerodice0.beardr.storage.toHex
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeUnit.SECONDS
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import okhttp3.Dns
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.TlsVersion
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.QueueDispatcher
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.mockwebserver.SocketPolicy
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class GatewayTest {
    private class Fixture(val server: MockWebServer, cert: HeldCertificate, pin: String?, previousAddress: String?) {
        val host = HostIdentity.parse("https://${if (pin == null) "fixture.example.test" else "192.168.1.2"}:${server.port}", pin)!!
        val previousHost = previousAddress?.let { host.lanAddress(it)!! }
        val keys = TestDeviceKeys()
        val store = TestCredentialStore(keys)
        val auth = SignedGatewayAuth(host, store, keys::signer, elapsed = { 0 }, wallSeconds = { 1_700_000_000 },
            previousHost = previousHost, challengeBudget = PaneChallengeBudget())
        private val trusted = HandshakeCertificates.Builder().addTrustedCertificate(cert.certificate).build()
        fun gatewayWith(auth: GatewayAuth, target: HostIdentity = host,
            dispatcher: okhttp3.Dispatcher = okhttp3.Dispatcher(), routeId: String? = null,
            routeRestore: Boolean = false) = Gateway(target, auth, OkHttpClient.Builder()
            .dispatcher(dispatcher)
            .dns(object : Dns { override fun lookup(hostname: String) = listOf(InetAddress.getLoopbackAddress()) })
            .apply {
                if (host.fingerprint != null) socketFactory(object : SocketFactory() {
                    override fun createSocket() = object : Socket() {
                        override fun connect(endpoint: SocketAddress, timeout: Int) {
                            val address = endpoint as InetSocketAddress
                            check(address.hostString == target.name && address.port == server.port)
                            super.connect(InetSocketAddress(InetAddress.getLoopbackAddress(), address.port), timeout)
                        }
                    }
                    override fun createSocket(host: String?, port: Int): Socket = error("Unbound sockets only")
                    override fun createSocket(host: String?, port: Int, local: InetAddress?, localPort: Int): Socket = error("Unbound sockets only")
                    override fun createSocket(host: InetAddress?, port: Int): Socket = error("Unbound sockets only")
                    override fun createSocket(host: InetAddress?, port: Int, local: InetAddress?, localPort: Int): Socket = error("Unbound sockets only")
                })
            }
            .sslSocketFactory(trusted.sslSocketFactory(), trusted.trustManager).build(),
            expectedGatewayId = routeId, routeRestore = routeRestore)
        val gateway = gatewayWith(auth)
        private val count = AtomicInteger()
        val challengeOverrides = LinkedBlockingQueue<MockResponse>()

        init {
            server.dispatcher = object : QueueDispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    if (request.path != AppSignature.CHALLENGE) return super.dispatch(request)
                    val index = count.incrementAndGet()
                    val nonce = AppSignature.b64url(ByteArray(24) { (index + it).toByte() })
                    return challengeOverrides.poll() ?: MockResponse().setBody(
                        """{"nonce":"$nonce","expires_in":60,"server_time":1700000000}""")
                }
            }
            auth.restore()
        }

        fun next(body: String, status: Int = 200) { server.enqueue(MockResponse().setResponseCode(status).setBody(body)) }
        suspend fun verifyCatalog(initial: PaneCatalog = PaneCatalog()) = coroutineScope {
            PaneRefresh(this, initial, gateway) { _, _ -> }.use { it.reloadAfterCommand() }
        }
        fun nextPair() = next("""{"device_id":"$TEST_DEVICE","token":"$TEST_TOKEN","idle_timeout_seconds":7776000}""", 201)
        fun nextSession(capabilities: String? = null) {
            val response = JSONObject().put("role", "app_device").put("deviceId", TEST_DEVICE)
            if (capabilities != null) response.put("capabilities", org.json.JSONArray(capabilities))
            next(response.toString())
        }

        fun nextFocusSession(supportsFocus: Boolean) =
            nextSession(if (supportsFocus) """["attach-focus","future-feature"]""" else null)

        suspend fun checkCapabilities(supportsFocus: Boolean) {
            nextFocusSession(supportsFocus)
            next("""{"id":"${"a".repeat(64)}"}""")
            next("[]")
            next("[]")
            gateway.list(null) {}
            assertEquals(supportsFocus, gateway.supports("attach-focus"))
        }
        fun takeProtected(): RecordedRequest? {
            while (true) {
                val request = server.takeRequest(2, SECONDS) ?: return null
                if (request.path != AppSignature.CHALLENGE) return request
            }
        }

        fun assertSignedJsonRequest(request: RecordedRequest, path: String) {
            assertEquals("POST", request.method)
            assertEquals(path, request.path)
            assertEquals("application/json", request.getHeader("Content-Type"))
            assertEquals("Beardr $TEST_TOKEN", request.getHeader("Authorization"))
            assertNull(request.getHeader("X-Beardr-Image-Token"))
            val body = request.body.clone().readByteString()
            val digest = "sha-256=:${body.sha256().base64()}:"
            assertEquals(digest, request.getHeader("Content-Digest"))
            val components = "\"@method\" \"@path\" \"@query\" \"beardr-origin\" \"beardr-host-id\" " +
                "\"content-digest\" \"authorization\" \"content-type\""
            val params = requireNotNull(request.getHeader("Signature-Input")).removePrefix("beardr=")
            assertTrue(params.startsWith("($components);created="))
            assertTrue(params.endsWith(";tag=\"beardr-app-http-v1\""))
            val base = listOf(
                "\"@method\": POST", "\"@path\": $path", "\"@query\": ?", "\"beardr-origin\": ${host.origin}",
                "\"beardr-host-id\": $TEST_HOST_ID", "\"content-digest\": $digest", "\"authorization\": Beardr $TEST_TOKEN",
                "\"content-type\": application/json", "\"@signature-params\": $params",
            ).joinToString("\n")
            val raw = Base64.getDecoder().decode(requireNotNull(request.getHeader("Signature")).removePrefix("beardr=:").removeSuffix(":"))
            val key = KeyFactory.getInstance("EC").generatePublic(X509EncodedKeySpec(keys.signer(TEST_HOST_ID, false).publicKey()))
            assertTrue(Signature.getInstance("SHA256withECDSA").run {
                initVerify(key)
                update(base.encodeToByteArray())
                verify(AppSignature.rawToDer(raw))
            })
        }

        companion object {
            fun run(pin: String? = null, cert: HeldCertificate = HeldCertificate.Builder()
                .addSubjectAlternativeName("fixture.example.test").build(), previousAddress: String? = null,
                block: suspend Fixture.() -> Unit) = MockWebServer().use { server ->
                server.useHttps(HandshakeCertificates.Builder().heldCertificate(cert).build().sslSocketFactory(), false)
                val fixture = Fixture(server, cert, pin, previousAddress)
                fixture.gateway.use { runBlocking { fixture.block() } }
            }
        }
    }

    @Test fun menuCanRefreshAfterSigningWithoutWaitingForTheChallengeResponse() = Fixture.run {
        val sign = CountDownLatch(1)
        val finish = CountDownLatch(1)
        val finished = CountDownLatch(1)
        val delayed = object : GatewayAuth by auth {
            override fun fetchPaneChallenge(ticket: PaneChallenge, send: (Request) -> Response) {
                try {
                    if (sign.await(5, SECONDS)) auth.fetchPaneChallenge(ticket, send)
                } finally { finished.countDown() }
            }
        }
        server.dispatcher = object : QueueDispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                finish.await(5, SECONDS)
                return MockResponse().setResponseCode(503)
            }
        }
        gatewayWith(delayed).use { client ->
            try {
                val signing = checkNotNull(client.prefetchPaneChallenge())
                assertTrue(signing.isActive)
                assertNull(client.prefetchPaneChallenge())
                sign.countDown()
                assertEquals(AppSignature.CHALLENGE, server.takeRequest(5, SECONDS)?.path)
                assertTrue(signing.isCompleted)
                assertEquals(1L, finished.count)
            } finally {
                sign.countDown()
                finish.countDown()
                assertTrue(finished.await(5, SECONDS))
            }
        }
    }

    @Test fun catalogWaitsForSigningEvenBeforeFallingBackToLegacyReads() = Fixture.run {
        coroutineScope {
            val signing = async(start = CoroutineStart.LAZY) { Unit }
            try {
                assertNull(gateway.listCatalog(signing))
                assertTrue(signing.isCompleted)
                assertEquals(0, server.requestCount)
            } finally { signing.cancel() }
        }
    }

    @Test fun discardedPrefetchBeforeSigningDoesNotStrandMenuRefresh() = Fixture.run {
        val aborted = object : GatewayAuth by auth {
            override fun fetchPaneChallenge(ticket: PaneChallenge, send: (Request) -> Response) {
                auth.discardPaneChallenge(ticket)
                auth.fetchPaneChallenge(ticket, send)
            }
        }
        gatewayWith(aborted).use { client ->
            withTimeout(5_000) { checkNotNull(client.prefetchPaneChallenge()).join() }
            assertEquals(0, server.requestCount)
        }
    }

    @Test fun cancelledUpgradeWithoutATicketCannotDiscardANewerSelection() = cancelledUpgrade(null)

    @Test fun cancelledUpgradeWithAStaleTicketCannotDiscardANewerSelection() = cancelledUpgrade(PaneChallenge())

    private fun cancelledUpgrade(oldTicket: PaneChallenge?) = Fixture.run {
        val idle = CountDownLatch(1)
        val dispatcher = okhttp3.Dispatcher().apply { idleCallback = Runnable { idle.countDown() } }
        val fetched = CountDownLatch(1)
        val cancelled = CountDownLatch(1)
        val observed = object : GatewayAuth by auth {
            override fun fetchPaneChallenge(ticket: PaneChallenge, send: (Request) -> Response) {
                auth.fetchPaneChallenge(ticket, send)
                fetched.countDown()
            }

            override fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response {
                try {
                    return auth.execute(request, send, proceed)
                } catch (error: IOException) {
                    cancelled.countDown()
                    throw error
                }
            }
        }
        gatewayWith(observed, dispatcher = dispatcher).use { client ->
            server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE))
            val old = client.attach(Pane("local", "old", "old", "pane"), 80, 24, object : Gateway.Session.Callbacks {
                override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = Unit
                override fun status(code: String, guidance: String) = Unit
            }, takeOver = false, focus = true, ticket = oldTicket)
            assertEquals("/api/ws", takeProtected()?.path)
            assertNotNull(client.prefetchPaneChallenge())
            assertTrue(fetched.await(5, SECONDS))
            val selected = checkNotNull(client.selectPaneChallenge())
            old.disconnect()
            assertTrue(cancelled.await(5, SECONDS))
            assertTrue(idle.await(5, SECONDS))
            assertTrue("the old upgrade cancelled the new ticket", selected.bind {})
            selected.unbind()
            val upgrade = Request.Builder().url(host.origin + "/api/ws").tag(PaneChallenge::class.java, selected).build()
            auth.execute(upgrade, { error("the selected nonce should be usable") }) { signed ->
                Response.Builder().request(signed).protocol(Protocol.HTTP_1_1).code(101).message("upgrade").body("".toResponseBody()).build()
            }.close()
            assertNotNull(auth.beginPaneChallenge())
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun whenBudgetIsHeldAutomaticBindingsYieldUntilSigningButNotTheUpgradeResponse() = Fixture.run {
        val fetched = CountDownLatch(1)
        val challenge = CountDownLatch(1)
        val release = CountDownLatch(1)
        val observed = object : GatewayAuth by auth {
            override fun fetchPaneChallenge(ticket: PaneChallenge, send: (Request) -> Response) {
                auth.fetchPaneChallenge(ticket, send)
                fetched.countDown()
            }

            override fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response =
                auth.execute(request, { signed ->
                    challenge.countDown()
                    check(release.await(5, SECONDS))
                    send(signed)
                }, proceed)
        }
        val dispatcher = StandardTestDispatcher()
        gatewayWith(observed).use { client ->
            assertNotNull(client.prefetchPaneChallenge())
            assertTrue(fetched.await(5, SECONDS))
            client.discardPaneChallenge()
            assertNull(client.prefetchPaneChallenge())
            server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE))
            Dispatchers.setMain(dispatcher)
            val connection = testTerminalConnection(mutableListOf())
            try {
                connection.select(client, Pane("local", "new", "pi", "pane", agent = "pi"), {}, null)
                connection.setForeground(true)
                connection.resize(80, 24)
                connection.setRendererReady(true)
                dispatcher.scheduler.runCurrent()
                assertTrue(challenge.await(5, SECONDS))
                coroutineScope {
                    val cancelled = async(start = CoroutineStart.UNDISPATCHED) { connection.awaitPaneSignature() }
                    assertFalse(cancelled.isCompleted)
                    cancelled.cancel()
                    val waiting = async(start = CoroutineStart.UNDISPATCHED) { connection.awaitPaneSignature() }
                    assertFalse(waiting.isCompleted)
                    release.countDown()
                    withTimeout(5_000) { waiting.await() }
                    assertEquals("/api/ws", takeProtected()?.path)
                    next("""{"text":"{}"}""")
                    assertEquals("{}", client.readKeybindings("local", null))
                    assertEquals("/api/keybindings", takeProtected()?.requestUrl?.encodedPath)
                    assertTrue(cancelled.isCancelled)
                    assertNull(client.prefetchPaneChallenge())
                }
            } finally {
                release.countDown()
                connection.destroy()
                dispatcher.scheduler.runCurrent()
                Dispatchers.resetMain()
            }
        }
    }

    @Test fun failedHandshakeBeforeSigningReleasesWaitersAndInvalidatesTheActivePrefetch() = Fixture.run {
        val release = CountDownLatch(1)
        val failing = object : GatewayAuth by auth {
            override fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response {
                check(release.await(5, SECONDS))
                throw IOException("handshake failed")
            }
        }
        gatewayWith(failing).use { client ->
            val ticket = checkNotNull(auth.beginPaneChallenge())
            val session = client.attach(Pane("local", "terminal", "pi", "pane"), 80, 24, object : Gateway.Session.Callbacks {
                override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = Unit
                override fun status(code: String, guidance: String) = Unit
            })
            session.use {
                coroutineScope {
                    val waiting = async(start = CoroutineStart.UNDISPATCHED) { session.awaitSignature() }
                    assertFalse(waiting.isCompleted)
                    release.countDown()
                    withTimeout(5_000) { waiting.await() }
                    assertTrue(session.isClosed())
                    assertFalse(ticket.bind {})
                }
            }
        }
    }

    @Test fun sameLanKeyWorksAfterCertificateRenewalAndAddressChange() {
        val original = HeldCertificate.Builder().commonName("original").build()
        val renewed = HeldCertificate.Builder().commonName("renewed").keyPair(original.keyPair).build()
        val pin = MessageDigest.getInstance("SHA-256").digest(original.keyPair.public.encoded).toHex()
        Fixture.run(pin, renewed, "https://192.168.1.1:8443") {
            nextSession()
            next("""{"id":"${"a".repeat(64)}"}""")
            next("[]")
            next("[]")
            gateway.list(null) {}
            assertEquals(previousHost to host, store.moved)
            val session = takeProtected()!!
            assertEquals(TlsVersion.TLS_1_3, session.handshake?.tlsVersion)
            assertEquals(host.origin, session.getHeader("Beardr-Origin"))
            assertEquals(TEST_HOST_ID, session.getHeader("Beardr-Host-Id"))
            assertEquals("Beardr $TEST_TOKEN", session.getHeader("Authorization"))
        }
    }

    @Test fun wrongLanKeyBlocksEvenATrustedCertificateBeforeCredentialsOrAddressUpdate() =
        Fixture.run(pin = "ab".repeat(32), previousAddress = "https://192.168.1.1:8443") {
            val diagnostics = mutableListOf<Diagnostic>()
            val error = runCatching { gateway.list(null, diagnostics::add) }.exceptionOrNull() as GatewayFailure
            assertEquals("tls_pin_mismatch", error.code)
            assertFalse(gateway.retryAnotherRoute)
            assertEquals(Stage.TLS, diagnostics.last().stage)
            assertNull(store.moved)
            assertEquals(0, server.requestCount)
        }

    @Test fun lanAddressDoesNotMoveWhenGatewayDoesNotRecognizeRegistration() {
        val cert = HeldCertificate.Builder().build()
        val pin = MessageDigest.getInstance("SHA-256").digest(cert.keyPair.public.encoded).toHex()
        Fixture.run(pin, cert, "https://192.168.1.1:8443") {
            challengeOverrides.add(MockResponse().setResponseCode(401).addHeader("WWW-Authenticate", "Beardr")
                .setBody("""{"error":{"code":"unauthenticated"}}"""))
            val failure = runCatching { gateway.list(null) {} }.exceptionOrNull() as GatewayFailure
            assertEquals("unauthenticated", failure.code)
            assertTrue(failure.guidance.contains("새 QR"))
            assertNull(store.moved)
        }
    }

    @Test fun failedPairingClosesTheLiveConnectionAndAllowsRecoveryWithStoredCredentials() = Fixture.run {
        val connection = HostConnection<Gateway>()
        connection.replace { gateway }
        try {
            next("[]")
            assertEquals(emptyList<Pane>(), gateway.listPanes())
            assertEquals("/api/panes", takeProtected()!!.path)
            val previous = store.credential
            next("""{"error":{"code":"pairing_code_invalid"}}""", 400)
            val attempt = connection.replace { gatewayWith(auth) }
            val input = Pairing.manual(host.origin, "012345")!!
            assertTrue(runCatching { attempt.list(input) {} }.exceptionOrNull() is GatewayFailure)
            assertEquals(AppSignature.PAIR, takeProtected()!!.path)
            assertFalse(attempt.pairingCompleted)
            assertSame(previous, store.credential)
            assertTrue(runCatching { gateway.listPanes() }.exceptionOrNull() is IOException)
            connection.close()
            assertNull(connection.current)
            assertSame(host, savedHostFor(host, listOf(host)))
            val restored = connection.replace { gatewayWith(auth) }
            nextSession()
            next("""{"id":"${"a".repeat(64)}"}""")
            next("[]")
            next("[]")
            restored.list(null) {}
            assertEquals("/api/session", takeProtected()!!.path)
        } finally {
            connection.close()
        }
    }

    @Test fun rePairingStopsOldGatewayBeforeReplacingItsKeyForHttpsAndMovedLan() {
        val cert = HeldCertificate.Builder().addSubjectAlternativeName("fixture.example.test").build()
        val pin = MessageDigest.getInstance("SHA-256").digest(cert.keyPair.public.encoded).toHex()
        for (fingerprint in listOf(null, pin)) Fixture.run(fingerprint, cert) {
            val previous = if (fingerprint == null) host else host.lanAddress("https://192.168.1.1:${server.port}")!!
            val previousAuth = SignedGatewayAuth(previous, store, keys::signer, elapsed = { 0 }, wallSeconds = { 1_700_000_000 })
                .apply { restore() }
            val old = gatewayWith(previousAuth, previous)
            val connection = HostConnection<Gateway>()
            connection.replace { old }
            try {
                next("[]")
                assertEquals(emptyList<Pane>(), old.listPanes())
                assertEquals(previous.origin, takeProtected()!!.getHeader("Beardr-Origin"))
                val replacementAuth = SignedGatewayAuth(host, store, keys::signer, elapsed = { 0 }, wallSeconds = { 1_700_000_000 })
                val start = server.requestCount
                val attempt = connection.replace { gatewayWith(replacementAuth) }
                // The old gateway must already be unusable when the replacement is created.
                assertTrue(runCatching { old.listPanes() }.exceptionOrNull() is IOException)
                assertEquals(start, server.requestCount)
                assertTrue(keys.contains(TEST_HOST_ID))
                nextPair()
                if (fingerprint != null) next("", 204)
                nextSession()
                val input = Pairing.manual(host.origin, "012345", fingerprint = fingerprint)!!
                if (fingerprint == null) {
                    next("""{"id":"${"a".repeat(64)}"}""")
                    next("[]")
                    next("[]")
                    attempt.list(input) {}
                    assertSame(attempt, connection.current)
                } else {
                    // Authentication is saved even when subsequent diagnosis fails.
                    next("{}")
                    val error = runCatching { attempt.list(input) {} }.exceptionOrNull() as GatewayFailure
                    assertEquals("gateway_version_unsupported", error.code)
                }
                assertTrue(attempt.pairingCompleted)
                assertFalse(keys.contains(TEST_HOST_ID))
                assertEquals(AppSignature.PAIR, takeProtected()!!.path)
                if (fingerprint != null) {
                    val revoke = takeProtected()!!
                    assertEquals(AppSignature.DEVICE, revoke.path)
                    assertEquals(TEST_HOST_ID, revoke.getHeader("Beardr-Host-Id"))
                }
                assertEquals("/api/session", takeProtected()!!.path)
                assertEquals("/api/build", takeProtected()!!.path)
                if (fingerprint == null) return@run
                assertEquals(host, savedHostFor(previous, listOf(host)))
                val restored = connection.replace { gatewayWith(replacementAuth) }
                nextSession()
                next("""{"id":"${"a".repeat(64)}"}""")
                next("[]")
                next("[]")
                restored.list(null) {}
                assertEquals("/api/session", takeProtected()!!.path)
            } finally {
                connection.close()
            }
        }
    }

    @Test fun pairingKeepsQrAndManualCredentialsSeparate() {
        for ((field, value) in listOf("secret" to "AAECAwQFBgcICQoLDA0ODxAREhMUFRYX", "code" to "012345")) Fixture.run {
            nextPair()
            nextSession()
            next("""{"id":"${"a".repeat(64)}"}""")
            next("""[{"host":{"id":"local"},"paneId":"w1:p1","terminalId":"t1","label":"test"}]""")
            next("""[{"id":"local","status":"local","stale":false}]""")
            val input = if (field == "secret") Pairing.scan("${host.origin}/#pair=$value")!! else Pairing.manual(host.origin, value)!!
            val diagnostics = mutableListOf<Diagnostic>()
            assertEquals(listOf(Pane("local", "t1", "test", "w1:p1", hostStatus = "local")), gateway.list(input, diagnostics::add).panes)
            assertEquals(Stage.entries, diagnostics.map { it.stage })
            val challenge = server.takeRequest(2, SECONDS)!!
            assertEquals(AppSignature.CHALLENGE, challenge.path)
            assertEquals("pair", JSONObject(challenge.body.readUtf8()).getString("purpose"))
            val request = takeProtected()!!
            assertEquals(AppSignature.PAIR, request.path)
            assertNull(request.getHeader("Cookie"))
            val body = JSONObject(request.body.readUtf8())
            assertEquals(value, body.getString(field))
            assertFalse(body.has(if (field == "code") "secret" else "code"))
            assertEquals("Beardr $TEST_TOKEN", takeProtected()!!.getHeader("Authorization"))
        }
    }

    @Test fun lanRePairingRevokesOnlyThePreviousRegistrationAndReportsFailure() {
        val cert = HeldCertificate.Builder().build()
        val pin = MessageDigest.getInstance("SHA-256").digest(cert.keyPair.public.encoded).toHex()
        for (status in listOf(204, 503)) Fixture.run(pin, cert) {
            val nextDevice = "12".repeat(16)
            val nextToken = "34".repeat(32)
            next("""{"device_id":"$nextDevice","token":"$nextToken","idle_timeout_seconds":7776000}""", 201)
            next("", status)
            next("""{"role":"app_device","deviceId":"$nextDevice"}""")
            next("""{"id":"${"a".repeat(64)}"}""")
            next("[]")
            next("[]")
            gateway.list(Pairing.manual(host.origin, "012345", fingerprint = pin)!!) {}
            val pair = requireNotNull(takeProtected())
            val delete = requireNotNull(takeProtected())
            val session = requireNotNull(takeProtected())
            assertEquals(AppSignature.PAIR, pair.path)
            assertEquals("DELETE", delete.method)
            assertEquals(AppSignature.DEVICE, delete.path)
            assertEquals(host.origin, delete.getHeader("Beardr-Origin"))
            assertEquals(TEST_HOST_ID, delete.getHeader("Beardr-Host-Id"))
            assertEquals("Beardr $TEST_TOKEN", delete.getHeader("Authorization"))
            assertEquals(TlsVersion.TLS_1_3, delete.handshake?.tlsVersion)
            assertEquals("Beardr $nextToken", session.getHeader("Authorization"))
            assertEquals(status != 204, gateway.oldRegistrationRevocationUnconfirmed)
            assertFalse(keys.contains(TEST_HOST_ID))
            assertEquals(nextDevice, (store.credential as StoredCredential.App).deviceId)
        }
    }

    @Test fun pairingAgainSkipsAnOrphanedAliasWithoutOverwritingItsKey() = Fixture.run {
        val oldPublicKey = keys.signer(TEST_HOST_ID, false).publicKey()
        store.credential = null
        val random = object : SecureRandom() {
            private var draw = 0
            override fun nextBytes(bytes: ByteArray) {
                when (draw++) {
                    0 -> bytes.fill(0xab.toByte()) // Existing alias left behind after deletion.
                    1 -> bytes.fill(0x12)
                    else -> super.nextBytes(bytes)
                }
            }
        }
        val freshAuth = SignedGatewayAuth(host, store, keys::signer, elapsed = { 0 }, wallSeconds = { 1_700_000_000 },
            random = random)
        nextPair()
        nextSession()
        next("""{"id":"${"a".repeat(64)}"}""")
        next("[]")
        next("[]")
        gatewayWith(freshAuth).use { client -> client.list(Pairing.manual(host.origin, "012345")!!) {} }
        val newHostId = "12".repeat(16)
        assertEquals(newHostId, (store.credential as StoredCredential.App).hostId)
        val request = requireNotNull(takeProtected())
        assertEquals(AppSignature.PAIR, request.path)
        assertEquals(newHostId, request.getHeader("Beardr-Host-Id"))
        assertArrayEquals(oldPublicKey, keys.signer(TEST_HOST_ID, false).publicKey())
        assertEquals(1, keys.newKeys)
    }

    @Test fun unusablePairingReceiptWarnsThatDeviceMayStillBeRegistered() = Fixture.run {
        next("""{"device_id":"$TEST_DEVICE","token":"invalid"}""", 201)
        val previous = store.credential
        val input = Pairing.manual(host.origin, "012345")!!
        val result = runCatching { gateway.list(input) {} }.exceptionOrNull() as GatewayFailure
        assertEquals("pairing_result_unknown", result.code)
        assertEquals(201, result.httpStatus)
        assertTrue(result.guidance.contains("기기 목록에서 발급된 등록을 해지"))
        val request = requireNotNull(takeProtected())
        assertEquals(AppSignature.PAIR, request.path)
        assertFalse(keys.contains(requireNotNull(request.getHeader("Beardr-Host-Id"))))
        assertSame(previous, store.credential)
        assertNull(store.lastAttempt)
    }

    @Test fun pairingSaveFailureWarnsToRevokeAndDropsOnlyTheNewKey() = Fixture.run {
        nextPair()
        val previous = store.credential
        store.saveFailure = IOException("Test write failure")
        val input = Pairing.manual(host.origin, "012345")!!
        val result = runCatching { gateway.list(input) {} }.exceptionOrNull() as GatewayFailure
        assertEquals("credential_store_failed", result.code)
        assertTrue(result.guidance.contains("호스트의 기기 목록에서 해지"))
        val request = requireNotNull(takeProtected())
        assertEquals(AppSignature.PAIR, request.path)
        val attempted = requireNotNull(store.lastAttempt)
        assertEquals(request.getHeader("Beardr-Host-Id"), attempted.hostId)
        assertFalse(keys.contains(attempted.hostId))
        assertTrue(keys.contains(TEST_HOST_ID))
        assertSame(previous, store.credential)
    }

    @Test fun asynchronousSigningExceptionIsDeliveredAsAnIoFailure() = Fixture.run {
        val broken = object : GatewayAuth by auth {
            override fun execute(request: Request, send: (Request) -> Response, proceed: (Request) -> Response): Response {
                throw IllegalArgumentException("fixture private detail")
            }
        }
        gatewayWith(broken).use { client ->
            val failures = LinkedBlockingQueue<Throwable>()
            client.graphics(object : WebSocketListener() {
                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) { failures.add(t) }
            })
            val failure = failures.poll(2, SECONDS) as GatewayFailure
            assertEquals("invalid_app_request", failure.code)
            assertNull(failure.cause)
            assertFalse(failure.guidance.contains("fixture private detail"))
            assertEquals(0, server.requestCount)
        }
    }

    @Test fun keybindingsReusePairedOriginAndPreserveRemoteError() = Fixture.run {
        val path = "~/.pi/agent/team keys/keybindings.json"
        next("""{"text":"{}"}""")
        assertEquals("{}", gateway.readKeybindings("local", path))
        val request = takeProtected()!!
        assertEquals("/api/keybindings", request.requestUrl!!.encodedPath)
        assertEquals("local", request.requestUrl!!.queryParameter("hostId"))
        assertEquals(path, request.requestUrl!!.queryParameter("path"))
        assertEquals(host.origin, request.getHeader("Beardr-Origin"))
        assertNull(request.getHeader("Origin"))
        assertNull(request.getHeader("Cookie"))
        assertEquals("Beardr $TEST_TOKEN", request.getHeader("Authorization"))

        next("""{"text":null}""")
        assertNull(gateway.readKeybindings("ssh:test", null))
        assertNull(takeProtected()!!.requestUrl!!.queryParameter("path"))
        next("""{"error":{"code":"remote_keybindings_unsupported"}}""", 403)
        val error = runCatching { gateway.readKeybindings("ssh:test", path) }.exceptionOrNull() as GatewayFailure
        assertEquals("remote_keybindings_unsupported", error.code)
    }

    @Test fun marksOnlyConfirmedHostsSelectableWithoutReorderingPanes() = Fixture.run {
        nextPair()
        nextSession()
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
        val panes = gateway.list(Pairing.manual(host.origin, "012345")!!) {}.panes
        assertEquals(order, panes.map { it.host })
        assertEquals(listOf("ssh:second", "ssh:first"), panes.filter { it.selectable }.map { it.host })
    }

    @Test fun catalogServesInitialDiagnosisAndCommandVerificationWithoutSeparateHostRead() = Fixture.run {
        nextSession("""["pane-catalog"]""")
        next("""{"id":"${"a".repeat(64)}"}""")
        val response = """{"panes":[{"host":{"id":"ssh:box"},"paneId":"p1","terminalId":"t1","label":"Box"}],
            "hosts":[{"id":"local","status":"local_unavailable","stale":true},
            {"id":"ssh:box","status":"connected","stale":false}]}"""
        next(response)
        val initial = gateway.list(null) {}
        assertTrue(gateway.supportsPaneCatalog)
        assertEquals(listOf("/api/session", "/api/build", "/api/catalog"), List(3) { takeProtected()?.path })
        assertFalse(initial.allows("local"))
        assertTrue(initial.panes.single().selectable)
        next(response.replace("connected", "connecting"))
        assertFalse(verifyCatalog(initial)!!.panes.single().selectable)
        assertEquals("/api/catalog", takeProtected()?.path)
    }

    @Test fun unavailableLocalWithoutSelectablePaneFailsInitialDiagnosis() = Fixture.run {
        nextSession("""["pane-catalog"]""")
        next("""{"id":"${"a".repeat(64)}"}""")
        next("""{"panes":[],"hosts":[{"id":"local","status":"local_unavailable","stale":true}]}""")
        val failure = runCatching { gateway.list(null) {} }.exceptionOrNull() as GatewayFailure
        assertEquals("herdr_unavailable", failure.code)
    }

    @Test fun rollbackRenegotiatesOnceAndUsesLegacyReadsOnlyForKnownErrors() = Fixture.run {
        for ((status, code) in listOf(400 to "invalid_app_request", 404 to "unknown_endpoint")) {
            nextSession("""["pane-catalog"]""")
            gateway.refreshCapabilities()
            next("""{"error":{"code":"$code"}}""", status)
            nextSession()
            next("[]")
            next("[]")
            assertNotNull(verifyCatalog())
            assertEquals(listOf("/api/session", "/api/catalog", "/api/session", "/api/panes", "/api/hosts"),
                List(5) { takeProtected()?.path })
            assertFalse(gateway.supportsPaneCatalog)
        }
        nextSession("""["pane-catalog"]""")
        gateway.refreshCapabilities()
        next("""{"error":{"code":"invalid_target"}}""", 400)
        next("""{"panes":[]}""")
        assertTrue(runCatching { gateway.listCatalog() }.isFailure)
        assertTrue(runCatching { gateway.listCatalog() }.isFailure)
        assertEquals(listOf("/api/session", "/api/catalog", "/api/catalog"), List(3) { takeProtected()?.path })
    }

    @Test fun herdrKeysRetryAfterFailureButReuseSuccessUntilInvalidated() = Fixture.run {
        val supported = """["herdr-commands","herdr-keys"]"""
        nextSession(supported)
        gateway.refreshCapabilities()
        val first = gateway.capabilities.value
        val cache = HerdrKeyCache()
        var reads = 0
        suspend fun attach() = cache.load { reads++; gateway.readHerdrKeys("local") }
        next("{}", 500)
        attach()
        assertNull(cache.keys)
        assertFalse(cache.loading)
        next("""{"source":"unavailable"}""")
        attach()
        assertNull(cache.keys)
        next("""{"source":"defaults","commands":[],"unsupported":[]}""")
        attach()
        assertNotNull(cache.keys)
        nextSession(supported)
        gateway.refreshCapabilities()
        assertEquals(first, gateway.capabilities.value)
        attach()
        assertEquals(3, reads)
        nextSession("""["herdr-commands"]""")
        gateway.refreshCapabilities()
        assertFalse(gateway.capabilities.value.herdrKeys)
        nextSession(supported)
        gateway.refreshCapabilities()
        assertNotEquals(first.keyGeneration, gateway.capabilities.value.keyGeneration)
    }

    @Test fun listRefreshUsesOnlyPaneAndHostEndpointsAfterConnection() = Fixture.run {
        nextSession()
        next("""{"id":"${"a".repeat(64)}"}""")
        next("[]")
        next("[]")
        gateway.list(null) {}
        assertEquals(listOf("/api/session", "/api/build", "/api/panes", "/api/hosts"), List(4) { takeProtected()?.path })
        next("""[{"host":{"id":"local"},"paneId":"p1","terminalId":"t1","label":"Renamed"}]""")
        next("""[{"id":"local","status":"local","stale":false},{"id":"ssh:remote","status":"connecting","stale":true}]""")
        val listing = verifyCatalog()!!
        assertEquals("Renamed", listing.panes.single().label)
        assertTrue(listing.hasRemote)
        assertFalse(listing.allows("ssh:remote"))
        assertEquals("/api/panes", takeProtected()?.path)
        assertEquals("/api/hosts", takeProtected()?.path)
    }

    @Test fun workbenchRefreshClearsRowsOnlyWhenHerdrIsUnavailable() = Fixture.run {
        nextSession()
        next("""{"id":"${"a".repeat(64)}"}""")
        next("""[{"host":{"id":"local"},"paneId":"p1","terminalId":"t1","label":"Active"}]""")
        next("""[{"id":"local","status":"local","stale":false}]""")
        val initial = gateway.list(null) {}
        val selected = initial.visiblePanes.single()

        coroutineScope {
            val updates = Channel<Pair<PaneCatalog, Boolean>>(Channel.UNLIMITED)
            PaneRefresh(this, initial, gateway) { catalog, fresh ->
                updates.trySend(catalog to fresh)
            }.use { refresh ->
                refresh.start(refreshNow = false)
                next("""{"error":{"code":"app_auth_unavailable"}}""", 503)
                next("""[{"id":"local","status":"local","stale":false}]""")
                refresh.refresh()
                val (retained, failedReadWasFresh) = withTimeout(5_000) { updates.receive() }
                assertFalse(failedReadWasFresh)
                assertEquals(listOf(selected), retained.visiblePanes)

                next("""{"error":{"code":"herdr_unavailable"}}""", 503)
                next("""[{"id":"local","status":"local_unavailable","stale":false}]""")
                refresh.refresh()
                val (cleared, unavailableReadWasFresh) = withTimeout(5_000) { updates.receive() }
                assertTrue(unavailableReadWasFresh)
                assertTrue(cleared.visiblePanes.isEmpty())
                assertSame(selected, cleared.updateSelection(selected))
            }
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

    private suspend fun Fixture.withPipeline(
        window: Any? = 8,
        expectReady: Boolean = true,
        test: (Gateway.Session, WebSocket, LinkedBlockingQueue<JSONObject>, LinkedBlockingQueue<Pair<String, String>>) -> Unit,
    ) {
        nextSession("""["input-pipeline"]""")
        gateway.refreshCapabilities()
        val frames = LinkedBlockingQueue<JSONObject>()
        val sockets = LinkedBlockingQueue<WebSocket>()
        val statuses = LinkedBlockingQueue<String>()
        val endings = LinkedBlockingQueue<Pair<String, String>>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        gateway.attach(Pane("host", "terminal", "test", "pane"), 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = Unit
            override fun status(code: String, guidance: String) { statuses.add(code) }
            override fun ended(code: String, guidance: String) { endings.add(code to guidance) }
        }).use { session ->
            val socket = sockets.poll(2, SECONDS)!!
            assertTrue(frames.poll(2, SECONDS)!!.getBoolean("inputPipeline"))
            socket.send("""{"type":"snapshot","data":"","offset":0}""")
            socket.send(JSONObject().put("type", "input-ready").put("inputWindow", window).toString())
            if (expectReady) {
                assertEquals("WS_READY", statuses.poll(2, SECONDS))
                assertEquals("resize", frames.poll(2, SECONDS)!!.getString("type"))
            }
            test(session, socket, frames, endings)
        }
    }

    @Test fun sessionRejectsOnlyTheFailedInputAndKeepsThePipelineOpen() = Fixture.run {
        withPipeline(3) { session, socket, frames, endings ->
            fun frame() = frames.poll(2, SECONDS) ?: error("No input frame")
            fun reply(frame: JSONObject) {
                assertTrue(socket.send("""{"type":"input-accepted","id":${frame.getLong("id")}}"""))
            }
            session.text("first")
            reply(frame())
            session.text("한"); session.text("글")
            session.keys("ctrl+c", "alt+x")
            session.text("later")
            session.text("\u001b[200~붙여넣기\nabc\u001b[201~")
            val first = frame()
            val second = frame()
            val keys = frame()
            assertEquals("한", first.getString("data"))
            assertEquals("글", second.getString("data"))
            assertEquals("send-keys", keys.getString("type"))
            assertEquals(listOf(2L, 3L, 4L), listOf(first, second, keys).map { it.getLong("id") })
            assertEquals("ctrl+c", keys.getJSONArray("keys").getString(0))
            assertEquals("alt+x", keys.getJSONArray("keys").getString(1))
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            reply(first)
            val later = frame()
            assertEquals(5L, later.getLong("id"))
            assertEquals("later", later.getString("data"))
            reply(second)
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            assertTrue(socket.send("""{"type":"error","id":4,"code":"input_failed"}"""))
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            reply(later)
            val paste = frame()
            assertEquals(6L, paste.getLong("id"))
            assertEquals("\u001b[200~붙여넣기\nabc\u001b[201~", paste.getString("data"))
            reply(paste)
            session.text("still open")
            val next = frame()
            assertEquals(7L, next.getLong("id"))
            assertEquals("still open", next.getString("data"))
            reply(next)
            assertFalse(session.isClosed())
            assertTrue(endings.isEmpty())
        }
    }

    @Test fun pipelineWaitsForInputResultsOnBothSidesOfPossibleAttachPtyInputEvenOnFailure() = Fixture.run {
        withPipeline() { session, socket, frames, _ ->
            session.text("first")
            session.text("\u0002"); session.text("f"); session.text("after prefix")
            session.scroll(1, 0, 0); session.text("after wheel"); session.text("plain")
            session.text("\u001b[5~"); session.text("after PgUp")
            listOf("first", "\u0002", "f", "after prefix", null, "after wheel", "plain", "\u001b[5~", "after PgUp")
                .forEachIndexed { index, data ->
                    val frame = frames.poll(2, SECONDS) ?: error("Missing input $index")
                    assertEquals(index + 1L, frame.getLong("id"))
                    if (data == null) assertEquals("wheel", frame.getJSONObject("scroll").getString("action"))
                    else assertEquals(data, frame.getString("data"))
                    assertNull(frames.poll(75, TimeUnit.MILLISECONDS))
                    val result = if (index == 0 || data == null) {
                        """{"type":"error","id":${index + 1},"code":"input_failed"}"""
                    } else {
                        """{"type":"input-accepted","id":${index + 1}}"""
                    }
                    assertTrue(socket.send(result))
                }
        }
    }

    @Test fun pipelineProtocolAndMachineErrorsKeepTheirDifferentGuidance() = Fixture.run {
        for ((message, expected) in listOf(
            """{"type":"error","id":3,"code":"input_window_full","discardAfter":false}""" to "WS_INPUT_REJECTED",
            """{"type":"error","id":1,"code":"machine_auth_required","discardAfter":true}""" to "machine_auth_required",
            """{"type":"error","id":1,"code":"input_failed","discardAfter":true}""" to "WS_INPUT_REJECTED",
        )) {
            withPipeline(2) { session, socket, frames, endings ->
                session.keys("a"); session.keys("b"); session.keys("c")
                assertEquals(1L, frames.poll(2, SECONDS)!!.getLong("id"))
                assertEquals(2L, frames.poll(2, SECONDS)!!.getLong("id"))
                socket.send(message)
                val (code, guidance) = endings.poll(2, SECONDS)!!
                assertEquals(expected, code)
                if (expected == "machine_auth_required") assertEquals(streamErrorHelp[code], guidance)
                else assertTrue(guidance.contains(if (message.contains("input_window_full")) "3번" else "1번"))
                assertTrue(session.isClosed())
                assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            }
        }
    }

    @Test fun takeoverDropsPendingAndQueuedInputsAndRestartsSequenceForTheReplacement() = Fixture.run {
        withPipeline(2) { session, socket, frames, endings ->
            session.keys("a"); session.keys("b"); session.keys("c")
            assertEquals(1L, frames.poll(2, SECONDS)!!.getLong("id"))
            assertEquals(2L, frames.poll(2, SECONDS)!!.getLong("id"))
            assertTrue(socket.send("""{"type":"pty-exit","reason":"takeover"}"""))
            assertEquals("WS_TAKEOVER", endings.poll(2, SECONDS)?.first)
            assertTrue(session.isClosed())
            session.keys("ignored")
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
        }
        withPipeline(2) { replacement, socket, frames, endings ->
            replacement.keys("d")
            val input = frames.poll(2, SECONDS)!!
            assertEquals(1L, input.getLong("id"))
            assertEquals("d", input.getJSONArray("keys").getString(0))
            assertTrue(socket.send("""{"type":"input-accepted","id":1}"""))
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            assertTrue(endings.isEmpty())
        }
    }

    @Test fun pipelineValidatesInputWindow() = Fixture.run {
        for (window in listOf(null, 1, 9, 3.5, "3")) {
            withPipeline(window, expectReady = false) { session, _, frames, endings ->
                assertEquals("WS_PROTOCOL", endings.poll(2, SECONDS)?.first)
                assertTrue(session.isClosed())
                assertTrue(frames.isEmpty())
            }
        }
    }

    private class Output(val bytes: ByteArray, val snapshot: Boolean, val consume: () -> Unit)

    private fun binaryFrame(kind: Int, offset: Long, payload: ByteArray = ByteArray(0)): ByteString {
        val buffer = ByteBuffer.allocate(9 + payload.size).order(ByteOrder.LITTLE_ENDIAN)
        buffer.put(kind.toByte()).putLong(offset).put(payload)
        return buffer.array().toByteString()
    }

    // Attaches with the given advertised capabilities and passes the attach frame, the peer socket,
    // the output callbacks and the status codes to the test.
    private suspend fun Fixture.withOutput(
        capabilities: String?,
        client: Gateway = gateway,
        observerOnly: Boolean = false,
        onGuidance: (String) -> Unit = {},
        test: (Gateway.Session, JSONObject, WebSocket, LinkedBlockingQueue<Output>, LinkedBlockingQueue<Pair<String, String>>, LinkedBlockingQueue<String>, LinkedBlockingQueue<JSONObject>) -> Unit,
    ) {
        if (client === gateway) {
            nextSession(capabilities)
            client.refreshCapabilities()
        }
        val frames = LinkedBlockingQueue<JSONObject>()
        val sockets = LinkedBlockingQueue<WebSocket>()
        val outputs = LinkedBlockingQueue<Output>()
        val statuses = LinkedBlockingQueue<String>()
        val endings = LinkedBlockingQueue<Pair<String, String>>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        client.attach(Pane("host", "terminal", "test", "pane"), 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) { outputs.add(Output(bytes, snapshot, consume)) }
            override fun status(code: String, guidance: String) {
                onGuidance(guidance)
                statuses.add(code)
            }
            override fun ended(code: String, guidance: String) { endings.add(code to guidance) }
        }, takeOver = false, focus = true, ticket = null, observerOnly = observerOnly).use { session ->
            val socket = sockets.poll(2, SECONDS)!!
            test(session, frames.poll(2, SECONDS)!!, socket, outputs, endings, statuses, frames)
        }
    }

    @Test fun verifiedInitialRouteAllowsInputButRestoringARouteRejectsWriterSnapshot() = Fixture.run {
        val id = "c".repeat(64)
        fun routeSession(value: String) = next("""{"role":"app_device","deviceId":"$TEST_DEVICE",
            "capabilities":["attach-focus","gateway-id","pty-binary"],"gatewayId":"$value","gatewayPath":"tailscale"}""")
        gatewayWith(auth, routeId = id).use { client ->
            routeSession("d".repeat(64))
            val error = runCatching { client.list(null) {} }.exceptionOrNull() as GatewayFailure
            assertEquals("gateway_identity_changed", error.code)
            assertFalse(client.retryAnotherRoute)
            routeSession(id)
            client.refreshCapabilities()
            withOutput(null, client) { _, attach, socket, outputs, _, _, _ ->
                assertEquals("attach", attach.getString("type"))
                assertFalse(attach.has("observerOnly"))
                assertFalse(attach.has("focus"))
                assertTrue(socket.send(binaryFrame(1, 0)))
                assertTrue(outputs.poll(2, SECONDS)!!.snapshot)
            }
        }
        gatewayWith(auth, routeId = id, routeRestore = true).use { client ->
            routeSession(id)
            client.refreshCapabilities()
            assertFalse(client.canSwitchSocket)
            var message = ""
            withOutput(null, client, observerOnly = true, onGuidance = { message = it }) { _, _, socket, _, _, statuses, _ ->
                assertTrue(socket.send(binaryFrame(2, 0)))
                assertEquals("WS_OBSERVER", statuses.poll(2, SECONDS))
                assertTrue(message.contains("보기 전용"))
                assertFalse(message.contains("다른 곳에서 사용 중"))
            }
            withOutput(null, client, observerOnly = true) { _, attach, socket, _, endings, _, _ ->
                assertEquals("attach", attach.getString("type"))
                assertTrue(attach.getBoolean("observerOnly"))
                assertFalse(attach.getBoolean("focus"))
                assertTrue(socket.send(binaryFrame(1, 0)))
                assertNotNull(endings.poll(2, SECONDS))
            }
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun onlyTheRestoredSelectionRemainsReadOnlyAcrossRetriesAndSplit() = Fixture.run {
        val dispatcher = StandardTestDispatcher()
        val frames = LinkedBlockingQueue<JSONObject>()
        val takeovers = LinkedBlockingQueue<WebSocket>()
        val statuses = mutableListOf<String>()
        val peer = object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                val frame = JSONObject(text)
                if (frame.getString("type") == "take-over") takeovers.add(webSocket)
                if (frame.getString("type") in setOf("attach", "take-over")) frames.add(frame)
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }
        suspend fun open(refresh: Boolean = false, start: () -> Unit): JSONObject {
            if (refresh) nextFocusSession(true)
            server.enqueue(MockResponse().withWebSocketUpgrade(peer))
            start()
            return withTimeout(2_000) {
                while (frames.isEmpty()) {
                    dispatcher.scheduler.runCurrent()
                    if (frames.isEmpty()) delay(10)
                }
                frames.remove()
            }
        }
        suspend fun awaitStatus(code: String) = withTimeout(2_000) {
            while (code !in statuses) {
                dispatcher.scheduler.runCurrent()
                if (code !in statuses) delay(10)
            }
        }
        gatewayWith(auth, routeRestore = true).use { client ->
            nextFocusSession(true)
            client.refreshCapabilities()
            Dispatchers.setMain(dispatcher)
            val primary = testTerminalConnection(statuses, onReady = { statuses.add("input-ready") })
            val split = testTerminalConnection(mutableListOf())
            try {
                for (connection in listOf(primary, split)) {
                    connection.resize(80, 24)
                    connection.setRendererReady(true)
                    connection.setForeground(true)
                }
                val restored = open {
                    primary.select(client, Pane("local", "left", "left", "p1"), {}, null, observerOnly = true)
                    primary.start()
                }
                assertTrue(restored.getBoolean("observerOnly"))
                assertFalse(restored.getBoolean("focus"))
                val other = open {
                    split.select(client, Pane("local", "right", "right", "p2"), {}, null, focus = false)
                    split.start()
                }
                assertFalse(other.has("observerOnly"))
                assertFalse(other.getBoolean("focus"))
                assertTrue(open(refresh = true) { primary.retry() }.getBoolean("observerOnly"))
                val denied = open(refresh = true) { primary.retry(takeOver = true) }
                assertEquals("take-over", denied.getString("type"))
                assertTrue(takeovers.remove().send("""{"type":"error","code":"attach_busy"}"""))
                awaitStatus("attach_busy")
                primary.setForeground(false)
                val stillObserver = open(refresh = true) { primary.setForeground(true) }
                assertEquals("attach", stillObserver.getString("type"))
                assertTrue(stillObserver.getBoolean("observerOnly"))

                val takeover = open(refresh = true) { primary.retry(takeOver = true) }
                assertEquals("take-over", takeover.getString("type"))
                assertFalse(takeover.has("observerOnly"))
                val writer = takeovers.remove()
                assertTrue(writer.send("""{"type":"snapshot","data":"","offset":0,"role":"writer"}"""))
                assertTrue(writer.send("""{"type":"input-ready"}"""))
                awaitStatus("input-ready")
                primary.setForeground(false)
                val resumed = open(refresh = true) { primary.setForeground(true) }
                assertEquals("attach", resumed.getString("type"))
                assertFalse(resumed.has("observerOnly"))

                val selected = open {
                    primary.select(client, Pane("local", "next", "next", "p3"), {}, null)
                    primary.start()
                }
                assertFalse(selected.has("observerOnly"))
                assertFalse(selected.has("focus"))
            } finally {
                primary.destroy()
                split.destroy()
                dispatcher.scheduler.runCurrent()
                Dispatchers.resetMain()
            }
        }
    }

    @Test fun binaryOutputIsNegotiatedAndKeepsOffsetsObserverNoticeAcksAndInputPolicy() = Fixture.run {
        withOutput("""["input-pipeline","pty-binary","future-feature"]""") { session, attach, socket, outputs, endings, statuses, _ ->
            assertTrue(attach.getBoolean("binaryOutput"))
            assertTrue(attach.getBoolean("inputPipeline"))
            // An empty observer snapshot is a header only; data offsets are connection-relative.
            assertTrue(socket.send(binaryFrame(2, 0)))
            val snapshot = outputs.poll(2, SECONDS)!!
            assertTrue(snapshot.snapshot && snapshot.bytes.isEmpty())
            assertEquals("WS_OBSERVER", statuses.poll(2, SECONDS))
            assertTrue(socket.send(binaryFrame(3, 3, "abc".toByteArray())))
            assertTrue(socket.send(binaryFrame(3, 5, byteArrayOf(0xe2.toByte(), 0x82.toByte()))))
            val first = outputs.poll(2, SECONDS)!!
            assertFalse(first.snapshot)
            assertEquals("abc", first.bytes.decodeToString())
            val second = outputs.poll(2, SECONDS)!!
            assertEquals(listOf(0xe2, 0x82), second.bytes.map { it.toInt() and 0xff })
            first.consume()
            second.consume()
            assertTrue(socket.send("""{"type":"input-ready","inputWindow":8}"""))
            assertEquals("WS_READY", statuses.poll(2, SECONDS))
            assertNull(outputs.poll(100, TimeUnit.MILLISECONDS))
            // Control and input results stay JSON and keep the fail-and-never-resend policy.
            session.text("x")
            assertTrue(socket.send("""{"type":"error","id":1,"code":"input_failed","discardAfter":true}"""))
            assertEquals("WS_INPUT_REJECTED", endings.poll(2, SECONDS)?.first)
            assertTrue(session.isClosed())
        }
    }

    @Test fun binaryChunksAreAcknowledgedWithCumulativeOffsetsAsJson() = Fixture.run {
        withOutput("""["pty-binary"]""") { _, _, socket, outputs, _, statuses, frames ->
            assertTrue(socket.send(binaryFrame(1, 2, "hi".toByteArray())))
            outputs.poll(2, SECONDS)!!.also { assertTrue(it.snapshot); it.consume() }
            assertEquals(2L, frames.poll(2, SECONDS)!!.getLong("offset"))
            assertTrue(socket.send(binaryFrame(3, 3, "!".toByteArray())))
            outputs.poll(2, SECONDS)!!.consume()
            val ack = frames.poll(2, SECONDS)!!
            assertEquals("pty-ack", ack.getString("type"))
            assertEquals(3L, ack.getLong("offset"))
            assertTrue(statuses.isEmpty())
        }
    }

    @Test fun peersWithoutPtyBinaryNeverGetTheFieldAndRejectBinaryOutput() = Fixture.run {
        withOutput(null) { session, attach, socket, outputs, endings, _, _ ->
            assertFalse(attach.has("binaryOutput"))
            assertTrue(socket.send("""{"type":"snapshot","data":"YQ==","offset":1,"role":"writer"}"""))
            assertEquals("a", outputs.poll(2, SECONDS)!!.bytes.decodeToString())
            assertTrue(socket.send(binaryFrame(3, 2, "b".toByteArray())))
            assertEquals("WS_PROTOCOL", endings.poll(2, SECONDS)?.first)
            assertTrue(session.isClosed())
        }
    }

    @Test fun malformedOrMixedOutputAfterNegotiationEndsWithAProtocolError() = Fixture.run {
        val hugeOffset = binaryFrame(1, -1)
        val frames: List<Pair<String, List<Any>>> = listOf(
            "truncated header" to listOf(ByteArray(8).toByteString()),
            "unknown kind 0" to listOf(binaryFrame(0, 0)),
            "unknown kind 4" to listOf(binaryFrame(4, 0)),
            "data before snapshot" to listOf(binaryFrame(3, 1, "a".toByteArray())),
            "second snapshot" to listOf(binaryFrame(1, 0), binaryFrame(2, 0)),
            "offset gap" to listOf(binaryFrame(1, 0), binaryFrame(3, 2, "a".toByteArray())),
            "offset repeat" to listOf(binaryFrame(1, 1, "a".toByteArray()), binaryFrame(3, 1, "b".toByteArray())),
            "u64 above Long.MAX_VALUE" to listOf(hugeOffset),
            "text snapshot" to listOf("""{"type":"snapshot","data":"","offset":0,"role":"writer"}"""),
            "text data" to listOf(binaryFrame(1, 0), """{"type":"pty-data","data":"YQ==","offset":1}"""),
        )
        for ((name, messages) in frames) {
            withOutput("""["pty-binary"]""") { session, _, socket, _, endings, _, _ ->
                for (message in messages) {
                    // The gateway may already have closed after an earlier invalid frame.
                    when (message) {
                        is ByteString -> socket.send(message)
                        else -> socket.send(message as String)
                    }
                }
                assertEquals(name, "WS_PROTOCOL", endings.poll(2, SECONDS)?.first)
                assertTrue(name, session.isClosed())
            }
        }
    }

    @Test fun parseBinaryOutputReadsKindOffsetAndPayload() {
        val frame = Gateway.parseBinaryOutput(binaryFrame(2, 0x0102030405L, "z".toByteArray()))
        assertTrue(frame.snapshot && frame.observer)
        assertEquals(0x0102030405L, frame.offset)
        assertEquals("z", frame.payload.decodeToString())
        assertFalse(Gateway.parseBinaryOutput(binaryFrame(3, 0)).snapshot)
        assertFalse(Gateway.parseBinaryOutput(binaryFrame(1, 0)).observer)
        for (invalid in listOf(binaryFrame(0, 0), binaryFrame(4, 0), binaryFrame(1, Long.MIN_VALUE), ByteArray(8).toByteString())) {
            assertTrue(runCatching { Gateway.parseBinaryOutput(invalid) }.isFailure)
        }
    }

    @Test fun refreshedCapabilitiesDropTheBinaryFieldAfterAGatewayRollback() = Fixture.run {
        for ((capabilities, expected) in listOf("""["pty-binary"]""" to true, """["input-pipeline"]""" to false, null to false)) {
            withOutput(capabilities) { _, attach, _, _, _, _, _ -> assertEquals(expected, attach.has("binaryOutput")) }
        }
    }

    @Test fun scrollPositionAndBottomReportAuthoritativeOffsetsInOrder() = Fixture.run {
        val frames = LinkedBlockingQueue<JSONObject>()
        val sockets = LinkedBlockingQueue<WebSocket>()
        val statuses = LinkedBlockingQueue<String>()
        val offsets = LinkedBlockingQueue<Pair<Long, Long>>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        gateway.attach(Pane("local", "terminal", "test", "pane"), 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = consume()
            override fun status(code: String, guidance: String) { statuses.add(code) }
            override fun scrollOffset(offset: Long, revision: Long) { offsets.add(offset to revision) }
        }).use { session ->
            fun frame() = frames.poll(2, SECONDS) ?: error("No client frame")
            val socket = sockets.poll(2, SECONDS)!!
            assertEquals("attach", frame().getString("type"))
            socket.send("""{"type":"snapshot","data":"","offset":0}""")
            assertEquals("pty-ack", frame().getString("type"))
            socket.send("""{"type":"input-ready"}""")
            assertEquals("resize", frame().getString("type"))
            session.scrollPosition(0)
            val initial = frame()
            assertEquals("position", initial.getJSONObject("scroll").getString("action"))
            session.scroll(2, 3, 4)
            session.scrollPosition(1)
            session.scrollPosition(1)
            session.scrollBottom(1)
            socket.send("""{"type":"input-accepted","id":${initial.getLong("id")},"offsetFromBottom":0}""")
            assertEquals(0L to 0L, offsets.poll(2, SECONDS))
            val wheel = frame()
            assertEquals("wheel", wheel.getJSONObject("scroll").getString("action"))
            socket.send("""{"type":"input-accepted","id":${wheel.getLong("id")}}""")
            for ((action, offset) in listOf("position" to 12L, "bottom" to 0L)) {
                val request = frame()
                assertEquals(action, request.getJSONObject("scroll").getString("action"))
                socket.send("""{"type":"input-accepted","id":${request.getLong("id")},"offsetFromBottom":$offset}""")
                assertEquals(offset to 1L, offsets.poll(2, SECONDS))
            }
            statuses.clear()
            session.scrollPiReply(2)
            val miss = frame()
            assertEquals("pi-reply", miss.getJSONObject("scroll").getString("action"))
            socket.send("""{"type":"error","id":${miss.getLong("id")},"code":"pi_reply_not_found"}""")
            assertEquals("PI_REPLY_NOT_FOUND", statuses.poll(2, SECONDS))
            session.scrollPiReply(3)
            val found = frame()
            socket.send("""{"type":"input-accepted","id":${found.getLong("id")},"offsetFromBottom":16}""")
            assertEquals(16L to 3L, offsets.poll(2, SECONDS))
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

    @Test fun rendererRecoveryWaitsForReleaseAndRepeatsTakeover() = checkRendererRecovery(true, "normal")

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun imeTargetResizeSendsImmediatelyAndCancelsPendingResize() = Fixture.run {
        val dispatcher = StandardTestDispatcher()
        val scheduler = dispatcher.scheduler
        val frames = LinkedBlockingQueue<JSONObject>()
        val sockets = LinkedBlockingQueue<WebSocket>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) {
                val frame = JSONObject(text)
                if (frame.getString("type") != "scroll") frames.add(frame)
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        fun frame(type: String) = checkNotNull(frames.poll(2, SECONDS)).also { assertEquals(type, it.getString("type")) }
        fun assertSize(cols: Int, rows: Int) = frame("resize").let {
            assertEquals(cols, it.getInt("cols"))
            assertEquals(rows, it.getInt("rows"))
        }
        Dispatchers.setMain(dispatcher)
        val connection = testTerminalConnection(mutableListOf())
        try {
            connection.select(gateway, Pane("local", "terminal", "test", "pane"), {}, null)
            connection.setForeground(true)
            connection.resize(80, 24)
            connection.setRendererReady(true)
            scheduler.runCurrent()
            frame("attach")
            val socket = checkNotNull(sockets.poll(2, SECONDS))
            socket.send("""{"type":"snapshot","data":"","offset":0}""")
            frame("pty-ack")
            socket.send("""{"type":"input-ready"}""")
            assertSize(80, 24)

            connection.resize(80, 19)
            scheduler.runCurrent()
            scheduler.advanceTimeBy(100)
            scheduler.runCurrent()
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            connection.resize(80, 12, imeTargetReady = true)
            scheduler.runCurrent()
            assertSize(80, 12)

            connection.resize(80, 12, imeTargetReady = true)
            scheduler.advanceTimeBy(150)
            scheduler.runCurrent()
            assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
        } finally {
            connection.destroy()
            scheduler.runCurrent()
            Dispatchers.resetMain()
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun wheelImmediatelyInvalidatesMousePositionAndRejectsOlderOffsets() = Fixture.run {
        val dispatcher = StandardTestDispatcher()
        val frames = LinkedBlockingQueue<JSONObject>()
        val sockets = LinkedBlockingQueue<WebSocket>()
        val offsets = mutableListOf<Long>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        fun frame(type: String) = checkNotNull(frames.poll(2, SECONDS)).also { assertEquals(type, it.getString("type")) }
        fun scrollFrame(action: String) = frame("scroll").also { assertEquals(action, it.getJSONObject("scroll").getString("action")) }
        suspend fun waitUntil(condition: () -> Boolean) = withTimeout(2_000) {
            while (!condition()) {
                dispatcher.scheduler.advanceTimeBy(10)
                dispatcher.scheduler.runCurrent()
                delay(10)
            }
        }
        Dispatchers.setMain(dispatcher)
        val connection = testTerminalConnection(mutableListOf()) { offsets.add(it) }
        try {
            connection.select(gateway, Pane("local", "terminal", "test", "pane"), {}, null)
            connection.setForeground(true)
            connection.resize(80, 24)
            connection.setRendererReady(true)
            dispatcher.scheduler.runCurrent()
            frame("attach")
            val socket = checkNotNull(sockets.poll(2, SECONDS))
            socket.send("""{"type":"snapshot","data":"","offset":0}""")
            frame("pty-ack")
            socket.send("""{"type":"input-ready"}""")
            frame("resize")
            fun accept(request: JSONObject, offset: Long? = null) {
                val reply = JSONObject().put("type", "input-accepted").put("id", request.getLong("id"))
                if (offset != null) reply.put("offsetFromBottom", offset)
                assertTrue(socket.send(reply.toString()))
            }
            waitUntil { frames.isNotEmpty() }
            accept(scrollFrame("position"), 0)
            waitUntil { connection.mouseScrollRevisionAtBottom == 0L }

            connection.scroll(1, 0, 0)
            assertNull(connection.mouseScrollRevisionAtBottom)
            accept(scrollFrame("wheel"))
            waitUntil { frames.isNotEmpty() }
            val stalePosition = scrollFrame("position")
            connection.scroll(1, 0, 0)
            accept(stalePosition, 0)
            accept(scrollFrame("wheel"))
            dispatcher.scheduler.runCurrent()
            assertNull(connection.mouseScrollRevisionAtBottom)
            assertEquals(listOf(0L), offsets)

            waitUntil { frames.isNotEmpty() }
            accept(scrollFrame("position"), 5)
            waitUntil { offsets.lastOrNull() == 5L }
            assertNull(connection.mouseScrollRevisionAtBottom)
            connection.scrollBottom()
            accept(scrollFrame("bottom"), 0)
            waitUntil { connection.mouseScrollRevisionAtBottom == 2L }
        } finally {
            connection.destroy()
            dispatcher.scheduler.runCurrent()
            Dispatchers.resetMain()
        }
    }

    @Test fun rendererRecoveryDoesNotEscalateAnOrdinaryAttach() = checkRendererRecovery(false, "normal")

    @Test fun rendererRecoveryDoesNotReattachWithoutNormalClose() = checkRendererRecovery(true, "gateway-stopping")

    @Test fun rendererRecoveryWithV011KeepsTheOldTakeoverFrame() = checkRendererRecovery(true, "normal", supportsFocus = false)

    @Test fun rendererRecoveryAfterRollbackKeepsTheOldTakeoverFrame() =
        checkRendererRecovery(true, "normal", reconnectSupportsFocus = false)

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun checkRendererRecovery(takeOver: Boolean, closeReason: String, supportsFocus: Boolean = true,
        reconnectSupportsFocus: Boolean = supportsFocus) = Fixture.run {
        checkCapabilities(supportsFocus)
        val dispatcher = StandardTestDispatcher()
        val frames = LinkedBlockingQueue<JSONObject>()
        val peer = LinkedBlockingQueue<WebSocket>()
        val statuses = mutableListOf<String>()
        val wsListener = object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { peer.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }
        server.enqueue(MockResponse().withWebSocketUpgrade(wsListener))
        if (closeReason == "normal") {
            nextFocusSession(reconnectSupportsFocus)
            server.enqueue(MockResponse().withWebSocketUpgrade(wsListener))
        }
        Dispatchers.setMain(dispatcher)
        val connection = testTerminalConnection(statuses)
        try {
            connection.select(gateway, Pane("local", "terminal", "test", "pane"), {}, null)
            connection.setForeground(true)
            connection.resize(80, 24)
            connection.setRendererReady(true)
            if (takeOver) connection.retry(takeOver = true)
            dispatcher.scheduler.runCurrent()
            val expected = if (takeOver) "take-over" else "attach"
            val initial = frames.poll(2, SECONDS)!!
            assertEquals(expected, initial.getString("type"))
            assertFalse(initial.has("focus"))
            val previous = peer.poll(2, SECONDS)!!
            connection.rendererContextLost(terminalLost = true)
            dispatcher.scheduler.runCurrent()
            assertEquals("detach", frames.poll(2, SECONDS)?.getString("type"))
            connection.resize(81, 24)
            connection.rendererContextLost(terminalLost = true)
            dispatcher.scheduler.runCurrent()
            assertNull(peer.poll(100, TimeUnit.MILLISECONDS))

            val normal = closeReason == "normal"
            assertTrue(previous.close(if (normal) 1000 else 1001, closeReason))
            withTimeout(2_000) {
                while (frames.isEmpty() && "ws_snapshot_release" !in statuses) {
                    delay(10)
                    dispatcher.scheduler.runCurrent()
                }
            }
            if (normal) {
                val recovered = frames.poll()!!
                assertEquals(expected, recovered.getString("type"))
                if (reconnectSupportsFocus) assertFalse(recovered.getBoolean("focus"))
                else assertFalse(recovered.has("focus"))
            } else {
                assertEquals("ws_snapshot_release", statuses.last())
                connection.resize(82, 24)
                dispatcher.scheduler.runCurrent()
                assertNull(peer.poll(100, TimeUnit.MILLISECONDS))
            }
        } finally {
            connection.destroy()
            dispatcher.scheduler.runCurrent()
            Dispatchers.resetMain()
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun splitKeepsBothAttachmentsUntilTheInactiveTerminalIsDestroyed() = Fixture.run {
        checkCapabilities(true)
        val dispatcher = StandardTestDispatcher()
        val frames = LinkedBlockingQueue<Pair<String, JSONObject>>()
        val left = Pane("local", "left", "left", "p1")
        val right = Pane("local", "right", "right", "p2")
        Dispatchers.setMain(dispatcher)
        val first = testTerminalConnection(mutableListOf())
        val second = testTerminalConnection(mutableListOf())
        suspend fun expect(pane: Pane, type: String): JSONObject = withTimeout(2_000) {
            while (frames.isEmpty()) {
                dispatcher.scheduler.runCurrent()
                if (frames.isEmpty()) delay(10)
            }
            val (socket, frame) = frames.remove()
            assertEquals(pane.terminal, socket)
            assertEquals(type, frame.getString("type"))
            frame
        }
        try {
            for ((pane, connection) in listOf(left to first, right to second)) {
                server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        frames.add(pane.terminal to JSONObject(text))
                    }
                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
                }))
                connection.select(gateway, pane, {}, null, focus = pane == left)
                connection.resize(40, 24)
                connection.setRendererReady(true)
                connection.setForeground(true)
                val attach = expect(pane, "attach")
                assertEquals(pane.terminal, attach.getString("terminalId"))
                if (pane == right) assertFalse(attach.getBoolean("focus")) else assertFalse(attach.has("focus"))
            }
            second.focusPane()
            expect(right, "focus-pane")
            first.destroy()
            expect(left, "detach")
            second.focusPane()
            expect(right, "focus-pane")
            second.setForeground(false)
            expect(right, "detach")
        } finally {
            first.destroy()
            second.destroy()
            dispatcher.scheduler.runCurrent()
            Dispatchers.resetMain()
        }
    }

    @Test fun foregroundReconnectDoesNotFocusButManualRetryDoes() = checkFocusFrames(true, initialFocus = true)

    @Test fun deferredOpenDoesNotFocusButSelectingItAgainDoes() = checkFocusFrames(true, initialFocus = false)

    @Test fun foregroundReconnectWithV011OmitsUnknownMessagesAndFields() = checkFocusFrames(false, initialFocus = true)

    @Test fun foregroundReconnectAfterRollbackOmitsUnknownMessagesAndFields() =
        checkFocusFrames(true, initialFocus = true, reconnectSupportsFocus = false)

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun checkFocusFrames(supportsFocus: Boolean, initialFocus: Boolean,
        reconnectSupportsFocus: Boolean = supportsFocus) = Fixture.run {
        checkCapabilities(supportsFocus)
        val dispatcher = StandardTestDispatcher()
        val frames = LinkedBlockingQueue<JSONObject>()
        val listener = object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) { frames.add(JSONObject(text)) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }
        server.enqueue(MockResponse().withWebSocketUpgrade(listener))
        repeat(2) {
            nextFocusSession(reconnectSupportsFocus)
            server.enqueue(MockResponse().withWebSocketUpgrade(listener))
        }
        Dispatchers.setMain(dispatcher)
        val connection = testTerminalConnection(mutableListOf())
        suspend fun nextFrame(): JSONObject = withTimeout(2_000) {
            while (frames.isEmpty()) {
                dispatcher.scheduler.runCurrent()
                if (frames.isEmpty()) delay(10)
            }
            frames.poll()!!
        }
        suspend fun frame(type: String): JSONObject = nextFrame().also { assertEquals(type, it.getString("type")) }
        try {
            connection.select(gateway, Pane("local", "terminal", "test", "pane"), {}, { _, _ -> }, focus = initialFocus)
            connection.resize(80, 24)
            connection.setRendererReady(true)
            connection.setForeground(true)
            dispatcher.scheduler.runCurrent()
            val attach = frame("attach")
            if (supportsFocus && !initialFocus) assertFalse(attach.getBoolean("focus"))
            else assertFalse(attach.has("focus"))
            connection.focusPane()
            if (supportsFocus) assertEquals(1, frame("focus-pane").length())
            else assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            connection.setForeground(false)
            frame("detach")
            connection.setForeground(true)
            dispatcher.scheduler.runCurrent()
            val reconnect = frame("attach")
            if (reconnectSupportsFocus) assertFalse(reconnect.getBoolean("focus"))
            else assertFalse(reconnect.has("focus"))
            connection.focusPane()
            if (reconnectSupportsFocus) assertEquals(1, frame("focus-pane").length())
            else assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
            connection.retry()
            dispatcher.scheduler.runCurrent()
            // The previous socket's detach may arrive after the new socket's attach.
            val retry = List(2) { nextFrame() }.single { it.getString("type") == "attach" }
            assertFalse(retry.has("focus"))
        } finally {
            connection.destroy()
            dispatcher.scheduler.runCurrent()
            Dispatchers.resetMain()
        }
    }

    private fun testTerminalConnection(statuses: MutableList<String>, onReady: () -> Unit = {},
        reportScroll: (Long) -> Unit = {}) =
        TerminalConnection(object : TerminalConnection.Listener {
            override fun invalidated(generation: Int) = Unit
            override fun attaching(pane: Pane) = Unit
            override fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = consume()
            override fun status(code: String, guidance: String, retry: Boolean) { statuses.add(code) }
            override fun inputReady(canAttachImage: Boolean) = onReady()
            override fun scrollOffset(offset: Long) = reportScroll(offset)
            override fun clearGraphics(epoch: Long) = Unit
            override fun renderGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit) = Unit
            override fun graphicsStatus(message: String) = Unit
        })

    @Test fun reportsSafeGatewayStreamErrorsAndRevokedSession() = Fixture.run {
        for (code in listOf("attach_busy", "pane_not_found", "machine_auth_required", "unauthenticated", "app_auth_unavailable", "unknown-secret")) {
            server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, text: String) {
                    when (code) {
                        "unauthenticated" -> webSocket.close(1008, code)
                        "app_auth_unavailable" -> webSocket.close(1013, code)
                        else -> webSocket.send("""{"type":"error","code":"$code"}""")
                    }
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

    @Test fun pipelineDrainsInputBeforeUploadingAndBlocksLaterInput() = Fixture.run {
        nextSession("""["input-pipeline"]""")
        gateway.refreshCapabilities()
        assertEquals("/api/session", takeProtected()?.path)
        val sockets = LinkedBlockingQueue<WebSocket>()
        val token = "c".repeat(32)
        val ready = LinkedBlockingQueue<Boolean>()
        val frames = LinkedBlockingQueue<JSONObject>()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { sockets.add(webSocket) }
            override fun onMessage(webSocket: WebSocket, text: String) {
                val frame = JSONObject(text)
                frames.add(frame)
                if (frame.getString("type") == "attach") {
                    webSocket.send("""{"type":"snapshot","data":"","offset":0}""")
                    webSocket.send("""{"type":"input-ready","imageToken":"$token","inputWindow":2}""")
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
            assertEquals("/api/ws", takeProtected()?.path)
            assertEquals(true, ready.poll(2, SECONDS))
            assertEquals("attach", frames.poll(2, SECONDS)?.getString("type"))
            assertEquals("pty-ack", frames.poll(2, SECONDS)?.getString("type"))
            assertEquals("resize", frames.poll(2, SECONDS)?.getString("type"))
            val socket = sockets.poll(2, SECONDS)!!
            session.keys("a"); session.keys("b")
            assertEquals(1L, frames.poll(2, SECONDS)!!.getLong("id"))
            assertEquals(2L, frames.poll(2, SECONDS)!!.getLong("id"))
            coroutineScope {
                val upload = async(start = CoroutineStart.UNDISPATCHED) { gateway.attachImage(pane, session, upload(bytes)) { _, _ -> } }
                session.text("next")
                assertNull(server.takeRequest(100, TimeUnit.MILLISECONDS))
                socket.send("""{"type":"input-accepted","id":1}""")
                assertNull(server.takeRequest(100, TimeUnit.MILLISECONDS))
                assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
                socket.send("""{"type":"input-accepted","id":2}""")
                val request = requireNotNull(takeProtected())
                assertEquals("POST", request.method)
                assertEquals("/api/pane/image?hostId=local&terminalId=t1", request.path)
                assertEquals("Beardr $TEST_TOKEN", request.getHeader("Authorization"))
                assertNull(request.getHeader("Cookie"))
                assertEquals(token, request.getHeader("X-Beardr-Image-Token"))
                assertArrayEquals(bytes, request.body.readByteArray())
                assertNull(frames.poll(100, TimeUnit.MILLISECONDS))
                assertTrue(upload.await())
                assertEquals("next", frames.poll(2, SECONDS)?.getString("data"))
            }
        }
    }

    private fun upload(bytes: ByteArray, kind: AttachmentKind = AttachmentKind.Image): AttachmentUpload {
        val file = java.io.File.createTempFile("attachment-test", ".upload")
        file.deleteOnExit()
        return AttachmentUpload.prepare(file, bytes.inputStream(), kind) {}
    }

    private suspend fun Fixture.attached(onReady: suspend (Gateway.Session, Pane) -> Unit) {
        val ready = CountDownLatch(1)
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                if (JSONObject(text).getString("type") != "attach") return
                webSocket.send("""{"type":"snapshot","data":"","offset":0}""")
                webSocket.send("""{"type":"input-ready","imageToken":"${"c".repeat(32)}"}""")
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        val pane = Pane("local", "t1", "test", "w1:p1")
        gateway.attach(pane, 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) { consume() }
            override fun status(code: String, guidance: String) = Unit
            override fun inputReady(canAttachImage: Boolean) { if (canAttachImage) ready.countDown() }
        }).use { session ->
            assertTrue(ready.await(2, SECONDS))
            onReady(session, pane)
        }
    }

    private suspend fun Fixture.listWith(session: String) {
        next(session)
        next("""{"id":"${"a".repeat(64)}"}""")
        next("[]")
        next("[]")
        gateway.list(null) {}
        repeat(4) { takeProtected() }
    }

    @Test fun uploadsVideoWithKindAndDigestOnlyWhenTheGatewayAdvertisesIt() = Fixture.run {
        listWith("""{"role":"app_device","deviceId":"$TEST_DEVICE","capabilities":["attach-focus","video-attach","future"]}""")
        assertTrue(gateway.supports("video-attach"))
        val bytes = ByteArray(300_000) { it.toByte() }
        attached { session, pane ->
            next("""{"usedFallback":false}""")
            val progress = mutableListOf<Long>()
            assertFalse(gateway.attachImage(pane, session, upload(bytes, AttachmentKind.Video)) { sent, _ -> progress.add(sent) })
            assertEquals("/api/ws", takeProtected()?.path)
            val request = takeProtected()!!
            assertEquals("/api/pane/image?hostId=local&terminalId=t1&kind=video", request.path)
            assertEquals("application/octet-stream", request.getHeader("Content-Type"))
            val digest = AppSignature.digest(okio.ByteString.of(*bytes))
            assertEquals(digest, request.getHeader("Content-Digest"))
            assertTrue(request.getHeader("Signature-Input")!!.contains("\"@query\""))
            assertArrayEquals(bytes, request.body.readByteArray())
            assertEquals(bytes.size.toLong(), progress.last())
        }
    }

    @Test fun oldGatewayWithoutCapabilitiesNeverReceivesAVideo() = Fixture.run {
        listWith("""{"role":"app_device","deviceId":"$TEST_DEVICE"}""")
        assertFalse(gateway.supports("video-attach"))
        attached { session, pane ->
            val failure = runCatching { gateway.attachImage(pane, session, upload(byteArrayOf(0, 0, 0, 24), AttachmentKind.Video)) { _, _ -> } }
                .exceptionOrNull() as GatewayFailure
            assertEquals("video_unsupported", failure.code)
            assertEquals("이 PC의 beardr를 업데이트하면 영상을 첨부할 수 있습니다.", failure.guidance)
            assertEquals("/api/ws", takeProtected()?.path)
            assertNull(takeProtected())
        }
    }

    @Test fun attachmentProgressDoesNotGoBackWhenTheSameBodyIsReplayed() {
        val bytes = ByteArray(150_000) { it.toByte() }
        val progress = mutableListOf<Long>()
        val body = upload(bytes, AttachmentKind.Video).requestBody { sent, _ -> progress.add(sent) }
        repeat(2) {
            val sink = okio.Buffer()
            body.writeTo(sink)
            assertArrayEquals(bytes, sink.readByteArray())
        }
        assertEquals(listOf(65536L, 131072L, 150000L), progress)
    }

    @Test fun attachmentCacheSweepOnlyRemovesStaleAttachmentFiles() {
        val dir = java.nio.file.Files.createTempDirectory("attachment-test").toFile()
        try {
            val now = System.currentTimeMillis()
            val old = now - TimeUnit.HOURS.toMillis(25)
            val stale = java.io.File(dir, "attachment-stale.upload").apply { writeText("a"); assertTrue(setLastModified(old)) }
            val recent = java.io.File(dir, "attachment-recent.upload").apply { writeText("b"); assertTrue(setLastModified(now)) }
            val unrelated = java.io.File(dir, "other.upload").apply { writeText("c"); assertTrue(setLastModified(old)) }
            AttachmentUpload.removeStaleCache(dir, now)
            assertFalse(stale.exists())
            assertTrue(recent.exists())
            assertTrue(unrelated.exists())
        } finally { dir.deleteRecursively() }
    }

    @Test fun attachmentCacheRejectsOversizeAndRecognisesKinds() {
        val file = java.io.File.createTempFile("attachment-test", ".upload")
        try {
            val big = java.io.InputStream.nullInputStream().let { object : java.io.InputStream() {
                var left = AttachmentKind.Image.maxBytes + 1
                override fun read() = if (left-- > 0) 0 else -1
                override fun read(b: ByteArray, o: Int, l: Int): Int { if (left <= 0) return -1; val n = minOf(l.toLong(), left).toInt(); left -= n; return n }
            } }
            val failure = runCatching { AttachmentUpload.prepare(file, big, AttachmentKind.Image) {} }.exceptionOrNull() as GatewayFailure
            assertEquals("image_too_large", failure.code)
        } finally { file.delete() }
        assertEquals(AttachmentKind.Video, AttachmentKind.recognize("video/quicktime", null))
        assertEquals(AttachmentKind.Video, AttachmentKind.recognize(null, "CLIP.MP4"))
        assertEquals(AttachmentKind.Image, AttachmentKind.recognize("image/png", "a.mp4"))
        assertEquals("invalid_video_format", (runCatching { AttachmentKind.recognize("video/x-matroska", "a.mkv") }.exceptionOrNull() as GatewayFailure).code)
    }

    @Test fun herdrCapabilitiesAreIndependentAndRequestsAreSigned() = Fixture.run {
        val pane = Pane("ssh:office", "t1", "shell", "w1:p1", workspaceId = "w1")
        val before = server.requestCount
        assertNull(gateway.readHerdrKeys(pane.host))
        assertTrue(runCatching { gateway.herdrCommand(pane, HerdrAction.NEW_TAB) }.isFailure)
        assertEquals(before, server.requestCount)
        nextSession("""["herdr-commands"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        assertTrue(gateway.supportsHerdrCommands)
        assertNull(gateway.readHerdrKeys(pane.host))
        next("""{"pane":{"workspaceId":"w1","paneId":"w1:p2","tabId":"tab2","terminalId":"t2"}}""")
        assertEquals(HerdrTarget("w1:p2", "t2", "w1", "tab2"), gateway.herdrCommand(pane, HerdrAction.NEW_TAB))
        val request = requireNotNull(takeProtected())
        assertSignedJsonRequest(request, "/api/herdr/command")
        val payload = JSONObject(request.body.readUtf8())
        assertEquals("new-tab", payload.getString("command"))
        assertEquals("w1", payload.getString("workspaceId"))
        nextSession("""["herdr-commands","herdr-keys"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        next("""{"source":"unavailable","prefix":null,"commands":[],"unsupported":[]}""")
        assertNull(gateway.readHerdrKeys(pane.host))
        val read = requireNotNull(takeProtected())
        assertEquals("GET", read.method)
        assertEquals("/api/herdr/keys", read.requestUrl!!.encodedPath)
        assertEquals(pane.host, read.requestUrl!!.queryParameter("hostId"))
        assertNotNull(read.getHeader("Signature"))
        assertTrue(gateway.supportsHerdrCommands)
        for (target in listOf("/api/herdr/keys", "/api/herdr/keys?hostId=a&path=b", "/api/herdr/keys?hostId=a&hostId=b")) {
            assertTrue(runCatching { AppSignature.route("GET", target) }.isFailure)
        }
    }

    @Test fun panePreviewIsASignedReadOfOnePaneAndNeverGuessesWithoutTheCapability() = Fixture.run {
        val pane = Pane("local", "t1", "shell", "w1:p1")
        val before = server.requestCount
        assertNull(gateway.readPanePreview(pane))
        assertEquals(before, server.requestCount)
        nextSession("""["pane-preview"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        assertTrue(gateway.supportsPanePreview)
        next("""{"text":"$ ls\nREADME"}""")
        assertEquals("$ ls\nREADME", gateway.readPanePreview(pane))
        val read = requireNotNull(takeProtected())
        assertEquals("GET", read.method)
        assertEquals("/api/pane/preview", read.requestUrl!!.encodedPath)
        assertEquals(setOf("hostId", "paneId", "terminalId"), read.requestUrl!!.queryParameterNames)
        assertEquals("w1:p1", read.requestUrl!!.queryParameter("paneId"))
        assertNotNull(read.getHeader("Signature"))
        // A pane that moved or closed is not an error to show: there is simply nothing to preview.
        for (status in listOf(404, 409)) {
            server.enqueue(MockResponse().setResponseCode(status).setBody("""{"error":{"code":"preview_target_changed"}}"""))
            assertNull(gateway.readPanePreview(pane))
            assertNotNull(takeProtected())
        }
        for (target in listOf("/api/pane/preview", "/api/pane/preview?hostId=a&paneId=b",
            "/api/pane/preview?hostId=a&paneId=b&terminalId=c&since=1", "/api/pane/preview?hostId=a&hostId=a&paneId=b&terminalId=c")) {
            assertTrue(target, runCatching { AppSignature.route("GET", target) }.isFailure)
        }
        assertNotNull(AppSignature.route("GET", "/api/pane/preview?hostId=a&paneId=b&terminalId=c"))
    }

    private val approvalTarget = ApprovalTarget("local", "w1:p1", "01".repeat(16), 1_900_000_000_000L)
    private val approvalToken = "ab".repeat(16)
    private fun previewBody() = JSONObject().put("requestId", approvalTarget.requestId).put("tool", "bash")
        .put("detail", "printf '%s' '한글'").put("expiresAtMs", approvalTarget.expiresAtMs).put("reviewToken", approvalToken)

    @Test fun approvalReviewAndBothDecisionsAreSignedAndNeedTheNewCapability() = Fixture.run {
        val before = server.requestCount
        assertEquals(ApprovalResult.Unsupported, gateway.previewApproval(approvalTarget))
        assertEquals(before, server.requestCount)
        nextSession("""["approval-actions"]""")
        gateway.refreshCapabilities()
        assertEquals("/api/session", takeProtected()?.path)
        val oldGateway = server.requestCount
        assertEquals(ApprovalResult.Unsupported, gateway.previewApproval(approvalTarget))
        assertEquals(oldGateway, server.requestCount)
        nextSession("""["approval-review"]""")
        gateway.refreshCapabilities()
        assertEquals("/api/session", takeProtected()?.path)

        for (approve in listOf(true, false)) {
            val previewStart = server.requestCount
            next(previewBody().toString())
            val preview = gateway.previewApproval(approvalTarget) as ApprovalPreview
            val request = requireNotNull(takeProtected())
            assertSignedJsonRequest(request, "/api/approval/preview")
            val payload = JSONObject(request.body.readUtf8())
            assertEquals(setOf("hostId", "paneId", "requestId"), payload.keys().asSequence().toSet())
            assertEquals(approvalTarget.requestId, payload.getString("requestId"))
            assertEquals("bash", preview.tool)
            assertEquals("printf '%s' '한글'", preview.detail)
            assertEquals(2, server.requestCount - previewStart) // Challenge and preview; no decision.

            next("{}")
            assertEquals(ApprovalResult.Applied, gateway.decideApproval(preview.decision, approve))
            val decision = requireNotNull(takeProtected())
            assertSignedJsonRequest(decision, "/api/approval")
            val body = JSONObject(decision.body.readUtf8())
            assertEquals(setOf("hostId", "paneId", "requestId", "decision", "reviewToken"), body.keys().asSequence().toSet())
            assertEquals(approvalTarget.requestId, body.getString("requestId"))
            assertEquals(approvalToken, body.getString("reviewToken"))
            assertEquals(if (approve) "approve" else "deny", body.getString("decision"))
        }
        for (route in listOf("/api/approval", "/api/approval/preview")) {
            assertTrue(runCatching { AppSignature.route("POST", "$route?hostId=a") }.isFailure)
            assertEquals(route, AppSignature.route("POST", route).path)
        }
    }

    @Test fun reopeningAnApprovalOnlyPreviewsTheOriginalRequest() = Fixture.run {
        nextSession("""["approval-review"]""")
        gateway.refreshCapabilities()
        takeProtected()
        val before = server.requestCount

        // Closing the review makes no decision. Reopening asks for the same request again.
        repeat(2) {
            next(previewBody().toString())
            val preview = gateway.previewApproval(approvalTarget) as ApprovalPreview
            assertEquals(approvalTarget, preview.decision.target)
            val request = requireNotNull(takeProtected())
            assertSignedJsonRequest(request, "/api/approval/preview")
            assertEquals(approvalTarget.requestId, JSONObject(request.body.readUtf8()).getString("requestId"))
        }

        // Even a complete preview for a newer request on this pane must not get decision buttons.
        next(previewBody().put("requestId", "ef".repeat(16)).toString())
        assertEquals(ApprovalResult.Unreviewable, gateway.previewApproval(approvalTarget))
        val request = requireNotNull(takeProtected())
        assertSignedJsonRequest(request, "/api/approval/preview")
        assertEquals(approvalTarget.requestId, JSONObject(request.body.readUtf8()).getString("requestId"))
        assertEquals(6, server.requestCount - before) // Three nonce/preview pairs, no decision POST.
    }

    @Test fun approvalRefusalsDoNotReplayOnEitherEndpoint() = Fixture.run {
        nextSession("""["approval-review"]""")
        gateway.refreshCapabilities()
        takeProtected()
        val reviewed = (ApprovalPreview.parse(approvalTarget, previewBody().toString().encodeToByteArray()) as ApprovalPreview).decision
        for ((status, code, expected) in listOf(
            Triple(409, "approval_stale", ApprovalResult.Stale),
            Triple(404, "approval_pane_not_found", ApprovalResult.Stale),
            Triple(409, "approval_input_held", ApprovalResult.InputHeld),
            Triple(409, "approval_unavailable", ApprovalResult.Unavailable),
            Triple(409, "approval_unreviewable", ApprovalResult.Unreviewable),
        )) {
            val response = """{"error":{"code":"$code"}}"""
            next(response, status)
            assertEquals(expected, gateway.previewApproval(approvalTarget))
            assertEquals("/api/approval/preview", takeProtected()?.path)
            next(response, status)
            val count = server.requestCount
            assertEquals(expected, gateway.decideApproval(reviewed, true))
            assertEquals("/api/approval", takeProtected()?.path)
            assertEquals("No replay of a refused decision", 2, server.requestCount - count)
        }
        server.enqueue(MockResponse().setResponseCode(401).addHeader("WWW-Authenticate", "Beardr")
            .setBody("""{"error":{"code":"app_nonce_invalid"}}"""))
        val count = server.requestCount
        assertTrue(runCatching { gateway.decideApproval(reviewed, true) }.exceptionOrNull() is GatewayFailure)
        assertEquals("/api/approval", takeProtected()?.path)
        assertEquals(2, server.requestCount - count)
    }

    @Test fun malformedExpiredMismatchedOrOverLimitPreviewsHaveNoDecisionTarget() = Fixture.run {
        nextSession("""["approval-review"]""")
        gateway.refreshCapabilities()
        takeProtected()
        val invalid = listOf(previewBody().put("detail", "x".repeat(4096)), previewBody().put("requestId", "ef".repeat(16)),
            previewBody().put("expiresAtMs", 0), previewBody().put("expiresAtMs", approvalTarget.expiresAtMs - 1),
            previewBody().put("reviewToken", approvalToken.uppercase()), previewBody().put("reviewToken", "bad"),
            previewBody().put("truncated", false), previewBody().put("detail", 3), previewBody().put("detail", ""),
            previewBody().apply { remove("detail") }, previewBody().put("tool", "\u001bbash"))
        for (data in invalid) {
            next(data.toString())
            assertEquals(ApprovalResult.Unreviewable, gateway.previewApproval(approvalTarget))
            assertEquals("/api/approval/preview", takeProtected()?.path)
        }
        val loneSurrogate = previewBody().put("detail", "abc").toString().replace("abc", "\\uD800")
        assertEquals(ApprovalResult.Unreviewable, ApprovalPreview.parse(approvalTarget, loneSurrogate.encodeToByteArray()))
        assertEquals(ApprovalResult.Unreviewable, ApprovalPreview.parse(approvalTarget, byteArrayOf(0xc0.toByte(), 0xaf.toByte())))
    }

    @Test fun approvalPreviewRejectsAmbiguousEnvelopes() {
        val valid = previewBody().toString()
        for (wire in listOf(valid + "{}", valid.dropLast(1) + ",}",
            valid.replace("\"detail\":", "\"detail\":\"duplicate\",\"detail\":"),
            valid.replace("\"detail\":", "detail:"), valid.replace("\"tool\":\"bash\"", "\"tool\":'bash'"))) {
            assertEquals(ApprovalResult.Unreviewable, ApprovalPreview.parse(approvalTarget, wire.encodeToByteArray()))
        }
        val exactlyFull = previewBody().put("detail", "x".repeat(4096 - previewBody().put("detail", "").toString().length)).toString()
        assertEquals(4096, exactlyFull.encodeToByteArray().size)
        assertTrue(ApprovalPreview.parse(approvalTarget, exactlyFull.encodeToByteArray()) is ApprovalPreview)
    }

    @Test fun approvalDecisionWithALostReplyIsNotResent() = Fixture.run {
        nextSession("""["approval-review"]""")
        gateway.refreshCapabilities()
        takeProtected()
        val reviewed = (ApprovalPreview.parse(approvalTarget, previewBody().toString().encodeToByteArray()) as ApprovalPreview).decision
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST))
        val before = server.requestCount
        assertTrue(runCatching { gateway.decideApproval(reviewed, false) }.exceptionOrNull() is IOException)
        assertEquals("/api/approval", takeProtected()?.path)
        assertEquals(2, server.requestCount - before) // One nonce, one decision, no retry.
    }

    @Test fun approvalGuardBlocksAtSendWithoutFallback() = Fixture.run {
        val closed = GatewayFailure("approval_locked", "no")
        val count = server.requestCount
        var checked = false
        val guard = ApprovalSendGuard { if (checked) throw closed else checked = true }
        val failure = runCatching { gateway.refreshCapabilitiesIfReachable(guard) }.exceptionOrNull()
        assertSame(closed, failure)
        assertEquals(count, server.requestCount)
    }

    @Test fun anUnreachableRouteIsReportedBeforeAnythingIsSent() = Fixture.run {
        server.shutdown()
        assertFalse(gateway.refreshCapabilitiesIfReachable())
    }

    @Test fun aReachableRouteRestoresItsOwnAuthWithoutAPriorRestore() = Fixture.run {
        fun freshAuth() = SignedGatewayAuth(host, store, keys::signer, elapsed = { 0 }, wallSeconds = { 1_700_000_000 },
            challengeBudget = PaneChallengeBudget())
        gatewayWith(freshAuth()).use { client ->
            val count = server.requestCount
            // The normal session call does not implicitly restore auth. This is the old approval path.
            assertEquals("unauthenticated", (runCatching { client.refreshCapabilities() }.exceptionOrNull() as GatewayFailure).code)
            assertEquals(count, server.requestCount)
            nextSession("""["approval-review"]""")
            assertTrue(client.refreshCapabilitiesIfReachable())
            assertTrue(client.supportsApprovalReview)
            val session = requireNotNull(takeProtected())
            assertEquals("/api/session", session.path)
            assertNotNull(session.getHeader("Signature"))
            assertEquals("Beardr $TEST_TOKEN", session.getHeader("Authorization"))
        }
        store.credential = null
        gatewayWith(freshAuth()).use { client ->
            val count = server.requestCount
            assertEquals("unauthenticated", (runCatching { client.refreshCapabilitiesIfReachable() }.exceptionOrNull() as GatewayFailure).code)
            assertEquals(count, server.requestCount)
        }
    }

    @Test fun aRefusalIsNotAReasonToTryAnotherRoute() = Fixture.run {
        challengeOverrides.add(MockResponse().setResponseCode(401).addHeader("WWW-Authenticate", "Beardr")
            .setBody("""{"error":{"code":"unauthenticated"}}"""))
        val failure = runCatching { gateway.refreshCapabilitiesIfReachable() }.exceptionOrNull()
        assertEquals("unauthenticated", (failure as GatewayFailure).code)
    }

    @Test fun aGatewayThatDiffersFromTheSavedOneIsNotAReasonToTryAnotherRoute() = Fixture.run {
        gatewayWith(auth, routeId = "a".repeat(64)).use { client ->
            next(JSONObject().put("role", "app_device").put("deviceId", TEST_DEVICE)
                .put("capabilities", org.json.JSONArray("""["gateway-id","approval-review"]"""))
                .put("gatewayId", "b".repeat(64)).put("gatewayPath", "tailscale").toString())
            val failure = runCatching { client.refreshCapabilitiesIfReachable() }.exceptionOrNull()
            assertEquals("gateway_identity_changed", (failure as GatewayFailure).code)
        }
    }

    @Test fun aFailureAfterTheRequestWasSentIsNotAReasonToTryAnotherRoute() = Fixture.run {
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST))
        val failure = runCatching { gateway.refreshCapabilitiesIfReachable() }.exceptionOrNull()
        assertTrue(failure is IOException)
    }

    @Test fun overviewOnlyUsesSignedReadAndItsChallengeAndValidatesTheRoute() = Fixture.run {
        val id = "a".repeat(64)
        fun response(identity: String = id, path: String = "tailscale", observed: String = "1700000000000000") =
            """{"gatewayId":"$identity","gatewayPath":"$path","observedUs":$observed,"panes":[],"hosts":[{"id":"local","status":"local","stale":false}]}"""
        repeat(5) { scenario ->
            val count = server.requestCount
            when (scenario) {
                0 -> next(response())
                1 -> next(response(identity = "b".repeat(64)))
                2 -> next(response(path = "lan"))
                3 -> next(response(observed = "1700000000.5"))
                else -> server.enqueue(appError(400, "invalid_app_request"))
            }
            val result = runCatching { gateway.readOverview(id) { } }
            when (scenario) {
                0 -> assertEquals(1_700_000_000_000_000L, result.getOrThrow()?.observedUs)
                1, 2 -> assertEquals("gateway_identity_changed", (result.exceptionOrNull() as GatewayFailure).code)
                3 -> assertTrue(result.isFailure)
                else -> assertNull(result.getOrThrow())
            }
            assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
            val request = requireNotNull(server.takeRequest(2, SECONDS))
            assertEquals(AppSignature.OVERVIEW, request.path)
            assertEquals("GET", request.method)
            assertNotNull(request.getHeader("Signature"))
            assertEquals("Beardr $TEST_TOKEN", request.getHeader("Authorization"))
            assertEquals(count + 2, server.requestCount)
        }
    }

    @Test fun overviewDoesNotFallBackOnAnAuthenticatedRefusal() = Fixture.run {
        server.enqueue(appError(401, "unauthenticated"))
        val failure = runCatching { gateway.readOverview("a".repeat(64)) { } }.exceptionOrNull() as GatewayFailure
        assertEquals("unauthenticated", failure.code)
        assertEquals(AppSignature.OVERVIEW, takeProtected()?.path)
        assertEquals(2, server.requestCount)
    }

    @Test fun aWrongLanKeyIsNotAReasonToTryAnotherRoute() = Fixture.run(pin = "ab".repeat(32)) {
        val failure = runCatching { gateway.refreshCapabilitiesIfReachable() }.exceptionOrNull()
        assertTrue(failure is IOException)
        assertEquals("tls_pin_mismatch", lanTransportFailure(failure!!)?.code)
    }

    private fun withPaneChallenge(block: suspend Fixture.(Gateway, Pane) -> Unit) = Fixture.run {
        val fetched = CountDownLatch(1)
        val observed = object : GatewayAuth by auth {
            override fun fetchPaneChallenge(ticket: PaneChallenge, send: (Request) -> Response) {
                auth.fetchPaneChallenge(ticket, send)
                fetched.countDown()
            }
        }
        gatewayWith(observed).use { client ->
            nextSession("""["herdr-commands","herdr-keys","pane-close","pane-close-programs"]""")
            client.refreshCapabilities()
            assertEquals("/api/session", takeProtected()?.path)
            assertNotNull(client.prefetchPaneChallenge())
            assertTrue(fetched.await(5, SECONDS))
            block(client, Pane("ssh:office", "t1", "shell", "w1:p1", workspaceId = "w1"))
        }
    }

    @Test fun changedAndMissingCommandTargetsKeepThePaneChallengeWithoutReplay() {
        for ((status, code) in listOf(409 to "command_target_changed", 404 to "command_target_not_found")) {
            withPaneChallenge { client, pane ->
                next("""{"error":{"code":"$code"}}""", status)
                val before = server.requestCount
                val error = runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() as GatewayFailure
                assertEquals(code, error.code)
                assertEquals(2, server.requestCount - before) // One nonce request, one signed command.
                assertNotNull(client.selectPaneChallenge())
            }
        }
    }

    @Test fun missingHostKeepsThePaneChallengeWithoutRefreshingCapabilities() = withPaneChallenge { client, pane ->
        suspend fun missingHost(path: String, request: suspend () -> Unit) {
            next("""{"error":{"code":"unknown_host"}}""", 404)
            val before = server.requestCount
            val error = runCatching { request() }.exceptionOrNull() as GatewayFailure
            assertEquals("unknown_host", error.code)
            assertEquals(404, error.httpStatus)
            assertEquals(streamErrorHelp[error.code], error.guidance)
            assertEquals(path, takeProtected()?.requestUrl?.encodedPath)
            assertEquals(2, server.requestCount - before) // No session refresh or replay.
        }
        missingHost("/api/herdr/keys") { client.readHerdrKeys(pane.host) }
        missingHost("/api/herdr/command") { client.herdrCommand(pane, HerdrAction.NEW_TAB) }
        missingHost("/api/close/preview") { client.previewClose(pane, null) }
        missingHost("/api/close") { client.closePane(pane) }
        assertNotNull(client.selectPaneChallenge())
    }

    @Test fun closeRefusalAndStalePreviewKeepThePaneChallenge() = withPaneChallenge { client, pane ->
        next("""{"error":{"code":"close_target_not_found"}}""", 404)
        assertTrue(runCatching { client.previewClose(pane, null) }.isFailure)
        next("""{"error":{"code":"close_confirmation_required"}}""", 409)
        assertTrue(runCatching { client.closePane(pane) }.isFailure)
        assertEquals("/api/close/preview", takeProtected()?.path)
        assertEquals("/api/close", takeProtected()?.path)
        assertNotNull(client.selectPaneChallenge())
    }

    @Test fun authServerAndUnrecognizedCommandErrorsDiscardThePaneChallenge() {
        for ((status, code) in listOf(401 to "unauthenticated", 502 to "herdr_command_failed",
            409 to "close_target_changed", 409 to "command_target_not_found")) {
            withPaneChallenge { client, pane ->
                server.enqueue(appError(status, code))
                val error = runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() as GatewayFailure
                assertEquals(status, error.httpStatus)
                assertNull("$status $code", client.selectPaneChallenge())
            }
        }
    }

    @Test fun proxyErrorsLeaveCommandOutcomeUnknownAndDiscardThePaneChallengeWithoutReplay() {
        for ((status, body) in listOf(502 to "<html>Bad Gateway</html>", 503 to "", 504 to """{"error":{"code":"proxy_timeout"}}""")) {
            withPaneChallenge { client, pane ->
                server.enqueue(MockResponse().setResponseCode(status).setHeader("Retry-After", "0").setBody(body))
                val before = server.requestCount
                val error = runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() as GatewayFailure
                assertEquals("command_outcome_unknown", error.code)
                assertEquals(status, error.httpStatus)
                assertTrue(error.guidance.contains("목록을 먼저 확인"))
                assertEquals("/api/herdr/command", takeProtected()?.path)
                assertEquals(2, server.requestCount - before)
                assertNull(client.selectPaneChallenge())
            }
        }
    }

    @Test fun failedKeyReadsAndChallengesAreNotUncertainWrites() = withPaneChallenge { client, pane ->
        next("", 502)
        val keys = runCatching { client.readHerdrKeys(pane.host) }.exceptionOrNull() as GatewayFailure
        assertEquals("gateway_http_error", keys.code)
        assertEquals("/api/herdr/keys", takeProtected()?.requestUrl?.encodedPath)
        challengeOverrides.add(MockResponse().setResponseCode(502))
        val before = server.requestCount
        val auth = runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() as GatewayFailure
        assertEquals("gateway_http_error", auth.code)
        assertEquals(1, server.requestCount - before) // No signed command was sent.
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
    }

    @Test fun disconnectedCommandDiscardsThePaneChallengeWithoutReplay() = withPaneChallenge { client, pane ->
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST))
        val before = server.requestCount
        assertTrue(runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() is IOException)
        assertEquals(2, server.requestCount - before)
        assertNull(client.selectPaneChallenge())
    }

    @Test fun signedCommandRollbackDisablesMenuAndKeysWithoutReplay() = withPaneChallenge { client, pane ->
        val generation = client.capabilities.value.keyGeneration
        next("""{"error":{"code":"invalid_app_request"}}""", 400)
        nextSession()
        val before = server.requestCount
        val error = runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() as GatewayFailure
        assertEquals("gateway_version_unsupported", error.code)
        assertFalse(client.supportsHerdrCommands)
        assertFalse(client.supportsHerdrKeys)
        assertNotEquals(generation, client.capabilities.value.keyGeneration)
        assertNull(client.selectPaneChallenge())
        assertNull(client.readHerdrKeys(pane.host))
        assertTrue(runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.isFailure)
        assertEquals(listOf("/api/herdr/command", "/api/session"), List(2) { takeProtected()?.path })
        assertEquals(4, server.requestCount - before) // Two challenges, one command, one session read.
    }

    @Test fun signedKeyRollbackInvalidatesKeysButKeepsAdvertisedCommands() = withPaneChallenge { client, pane ->
        val generation = client.capabilities.value.keyGeneration
        next("""{"error":{"code":"invalid_app_request"}}""", 400)
        nextSession("""["herdr-commands"]""")
        val before = server.requestCount
        val error = runCatching { client.readHerdrKeys(pane.host) }.exceptionOrNull() as GatewayFailure
        assertEquals("gateway_version_unsupported", error.code)
        assertTrue(client.supportsHerdrCommands)
        assertFalse(client.supportsHerdrKeys)
        assertNotEquals(generation, client.capabilities.value.keyGeneration)
        assertNull(client.selectPaneChallenge())
        assertNull(client.readHerdrKeys(pane.host))
        assertEquals("/api/herdr/keys", takeProtected()?.requestUrl?.encodedPath)
        assertEquals("/api/session", takeProtected()?.path)
        assertEquals(4, server.requestCount - before)
    }

    @Test fun ambiguousSignedCommandFailureKeepsOriginalErrorUnlessRollbackIsConfirmed() = withPaneChallenge { client, pane ->
        val initial = client.capabilities.value
        for (sessionAvailable in listOf(true, false)) {
            next("""{"error":{"code":"invalid_app_request"}}""", 400)
            if (sessionAvailable) nextSession("""["herdr-commands","herdr-keys","pane-close","pane-close-programs"]""")
            else next("", 503)
            val before = server.requestCount
            val error = runCatching { client.herdrCommand(pane, HerdrAction.NEW_TAB) }.exceptionOrNull() as GatewayFailure
            assertEquals("invalid_app_request", error.code)
            assertEquals(400, error.httpStatus)
            assertEquals(initial, client.capabilities.value)
            assertEquals(listOf("/api/herdr/command", "/api/session"), List(2) { takeProtected()?.path })
            assertEquals(4, server.requestCount - before)
            assertNull(client.selectPaneChallenge())
        }
    }

    @Test fun rolledBackHerdrRouteRefreshesCapabilitiesWithoutReplayingCommand() = Fixture.run {
        nextSession("""["herdr-commands","herdr-keys"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        next("", 404)
        nextSession()
        val pane = Pane("local", "t1", "shell", "w1:p1", workspaceId = "w1")
        assertTrue(runCatching { gateway.herdrCommand(pane, HerdrAction.NEW_TAB) }.isFailure)
        assertFalse(gateway.supportsHerdrCommands)
        assertFalse(gateway.supportsHerdrKeys)
        assertEquals("/api/herdr/command", takeProtected()?.path)
        assertEquals("/api/session", takeProtected()?.path)
    }

    @Test fun herdrStopsAtEdgesAndNeverRetriesAnUncertainWrite() = Fixture.run {
        nextSession("""["herdr-commands"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        val pane = Pane("local", "t1", "shell", "w1:p1", workspaceId = "w1")
        for ((status, code) in listOf(200 to "no_neighbor", 200 to "single_tab",
            400 to "invalid_command", 403 to "invalid_app_request",
            409 to "command_target_changed", 502 to "command_snapshot_failed", 502 to "herdr_command_unsupported",
            502 to "herdr_command_failed", 502 to "machine_auth_required", 503 to "app_auth_unavailable")) {
            next(if (status == 200) """{"pane":null,"reason":"$code"}""" else """{"error":{"code":"$code"}}""", status)
            val before = server.requestCount
            val failure = runCatching { gateway.herdrCommand(pane, HerdrAction.SPLIT_DOWN) }.exceptionOrNull() as GatewayFailure
            assertEquals(code, failure.code)
            streamErrorHelp[code]?.let { assertEquals(it, failure.guidance) }
            // Only a proven refusal says nothing ran; an unreadable outcome must not claim that.
            assertEquals(code == "herdr_command_unsupported", failure.guidance.contains("아무것도 실행하지 않았"))
            assertEquals("/api/herdr/command", takeProtected()?.path)
            assertEquals(2, server.requestCount - before) // One challenge and one write.
        }
    }

    @Test fun unexpectedSuccessResponsesDoNotConfirmACommand() = withPaneChallenge { client, pane ->
        for ((status, body) in listOf(204 to "", 200 to "{}")) {
            next(body, status)
            val before = server.requestCount
            val failure = runCatching { client.herdrCommand(pane, HerdrAction.SPLIT_RIGHT) }.exceptionOrNull() as GatewayFailure
            assertEquals("command_outcome_unknown", failure.code)
            assertEquals(status, failure.httpStatus)
            assertEquals(2, server.requestCount - before)
        }
    }

    @Test fun olderGatewayDoesNotReceiveACloseRequest() = Fixture.run {
        checkCapabilities(supportsFocus = false)
        assertFalse(gateway.supportsPaneClose)
        val requests = server.requestCount
        val error = runCatching { gateway.closePane(Pane("local", "t1", "shell", "w1:p1")) }.exceptionOrNull() as GatewayFailure
        assertEquals("close_unsupported", error.code)
        assertEquals(requests, server.requestCount)
    }

    @Test fun closePreviewRequiresBothCapabilitiesAndSignsTheTabPayloadOnItsOwnPath() = Fixture.run {
        val pane = Pane("local", "t1", "shell", "w1:p1", tabId = "w1:t1")
        for (capabilities in listOf("""["pane-close"]""", """["pane-close-programs"]""")) {
            nextSession(capabilities)
            gateway.refreshCapabilities()
            assertNotNull(takeProtected())
            val before = server.requestCount
            assertFalse(gateway.supportsClosePreview)
            assertTrue(gateway.previewClose(pane, null).isEmpty())
            assertEquals(before, server.requestCount)
        }
        nextSession("""["pane-close","pane-close-programs"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        assertTrue(gateway.supportsClosePreview)
        next("""{"programs":{"t1":"fish","t2":null,"t3":42,"unrequested":"bash"}}""")
        assertEquals(mapOf("t1" to "fish"), gateway.previewClose(pane, listOf("t1", "t2", "t3", "t1")))
        val tab = requireNotNull(takeProtected())
        assertSignedJsonRequest(tab, "/api/close/preview")
        val review = JSONObject(tab.body.readUtf8())
        assertEquals("tab", review.getString("kind"))
        assertEquals("local", review.getString("hostId"))
        assertEquals("w1:t1", review.getString("tabId"))
        assertEquals("""["t1","t2","t3"]""", review.getJSONArray("terminalIds").toString())
        next("""{"programs":{"t1":"fish"}}""")
        assertEquals(mapOf("t1" to "fish"), gateway.previewClose(pane, null))
        val single = requireNotNull(takeProtected())
        assertSignedJsonRequest(single, "/api/close/preview")
        val reviewPane = JSONObject(single.body.readUtf8())
        assertEquals("pane", reviewPane.getString("kind"))
        assertEquals("w1:p1", reviewPane.getString("paneId"))
        assertEquals("t1", reviewPane.getString("terminalId"))
    }

    @Test fun outputSearchNeedsItsCapabilityAndSignsOneReadOnlyJsonRequest() = Fixture.run {
        val pane = Pane("ssh:office", "t1", "review", "w1:p1")
        val before = server.requestCount
        val unsupported = runCatching { gateway.searchOutput(pane, "needle") }.exceptionOrNull() as GatewayFailure
        assertEquals("search_unsupported", unsupported.code)
        assertEquals(before, server.requestCount)
        nextSession("""["output-search"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        assertTrue(gateway.supportsOutputSearch)
        next("""{"source":"scrollback","total":2,"searchedRows":1000,"complete":false,"maxRows":1000,
            |"scroll":{"offsetFromBottom":0,"maxOffsetFromBottom":90,"viewportRows":40},
            |"matches":[{"row":990,"text":"needle one","fromBottom":9,"offsetFromBottom":0},
            |{"row":12,"text":"needle two","fromBottom":987,"offsetFromBottom":90}]}""".trimMargin())
        val result = gateway.searchOutput(pane, "  needle ")
        assertEquals(listOf("needle one", "needle two"), result.matches.map { it.text })
        assertEquals(listOf(0L, 90L), result.matches.map { it.offsetFromBottom })
        assertEquals(2, result.total)
        assertFalse(result.complete)
        val request = requireNotNull(takeProtected())
        assertSignedJsonRequest(request, "/api/pane/search")
        val payload = JSONObject(request.body.readUtf8())
        assertEquals(3, payload.length())
        assertEquals("ssh:office", payload.getString("hostId"))
        assertEquals("t1", payload.getString("terminalId"))
        assertEquals("needle", payload.getString("query"))
    }

    @Test fun outputSearchReportsRefusalsWithoutRetryingOrDiscardingThePaneChallenge() = withPaneChallenge { client, pane ->
        nextSession("""["output-search"]""")
        client.refreshCapabilities()
        assertNotNull(takeProtected())
        for ((status, code) in listOf(400 to "invalid_search", 404 to "search_pane_not_found", 502 to "search_failed")) {
            next("""{"error":{"code":"$code"}}""", status)
            val before = server.requestCount
            val failure = runCatching { client.searchOutput(pane, "needle") }.exceptionOrNull() as GatewayFailure
            assertEquals(code, failure.code)
            assertEquals(status, failure.httpStatus)
            assertEquals("/api/pane/search", takeProtected()?.path)
            assertEquals(2, server.requestCount - before) // One challenge and one request, no replay.
        }
        next("""{"matches":[{"text":"x","fromBottom":-1,"offsetFromBottom":0}],"total":1,"searchedRows":1,"complete":true,"maxRows":1000}""")
        assertTrue(runCatching { client.searchOutput(pane, "x") }.isFailure)
    }

    @Test fun closeDistinguishesNotSentFromUnknownOutcomeWithoutRetrying() = Fixture.run {
        nextSession("""["pane-close"]""")
        gateway.refreshCapabilities()
        assertNotNull(takeProtected())
        val pane = Pane("local", "t1", "shell", "w1:p1")
        val errors = listOf(
            Triple(502, "close_snapshot_failed", "요청을 보내지 않았습니다"),
            Triple(502, "herdr_close_failed", "완료됐는지 확인하지 못했습니다"),
            Triple(409, "close_confirmation_required", "별도로 확인"),
            Triple(409, "close_requires_herdr", "워크트리"),
        )
        for ((status, code, guidance) in errors) {
            next("""{"error":{"code":"$code"}}""", status)
            val before = server.requestCount
            val failure = runCatching { gateway.closePane(pane) }.exceptionOrNull() as GatewayFailure
            assertEquals(code, failure.code)
            assertTrue(failure.guidance.contains(guidance))
            assertEquals("/api/close", takeProtected()?.path)
            assertEquals(2, server.requestCount - before)
        }
        for (status in listOf(200, 502)) {
            next("", status)
            val failure = runCatching { gateway.closePane(pane) }.exceptionOrNull() as GatewayFailure
            assertEquals("close_outcome_unknown", failure.code)
            assertEquals("/api/close", takeProtected()?.path)
        }
    }

    @Test fun closeSignsExactJsonAndDoesNotRetryChangedTargets() = Fixture.run {
        nextSession("""["pane-close"]""")
        next("""{"id":"${"a".repeat(64)}"}""")
        next("[]")
        next("[]")
        gateway.list(null) {}
        assertTrue(gateway.supportsPaneClose)
        repeat(4) { assertNotNull(takeProtected()) }
        val pane = Pane("ssh:office", "t1", "review", "w1:p1", tabId = "w1:t1")
        next("", 204)
        gateway.closePane(pane)
        val request = requireNotNull(takeProtected())
        assertSignedJsonRequest(request, "/api/close")
        val payload = JSONObject(request.body.readUtf8())
        assertEquals(4, payload.length())
        assertEquals("pane", payload.getString("kind"))
        assertEquals("t1", payload.getString("terminalId"))
        assertEquals("w1:p1", payload.getString("paneId"))
        assertEquals("ssh:office", payload.getString("hostId"))
        next("""{"error":{"code":"close_target_changed"}}""", 409)
        val before = server.requestCount
        val error = runCatching { gateway.closeTab(pane, listOf("t1", "t2", "t1")) }.exceptionOrNull() as GatewayFailure
        assertEquals("close_target_changed", error.code)
        assertEquals(409, error.httpStatus)
        assertEquals(2, server.requestCount - before) // One nonce request, one signed close.
        val tab = JSONObject(requireNotNull(takeProtected()).body.readUtf8())
        assertEquals(4, tab.length())
        assertEquals("tab", tab.getString("kind"))
        assertEquals("ssh:office", tab.getString("hostId"))
        assertEquals("w1:t1", tab.getString("tabId"))
        assertEquals("[\"t1\",\"t2\"]", tab.getJSONArray("terminalIds").toString())
    }

    @Test fun imagePrefixConflictKeepsTheInputGuidance() = Fixture.run {
        val ready = CountDownLatch(1)
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                if (JSONObject(text).getString("type") != "attach") return
                webSocket.send("""{"type":"snapshot","data":"","offset":0}""")
                webSocket.send("""{"type":"input-ready","imageToken":"${"c".repeat(32)}"}""")
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        next("""{"error":{"code":"image_prefix_pending"}}""", 409)
        val pane = Pane("local", "t1", "test", "w1:p1")
        gateway.attach(pane, 80, 24, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) { consume() }
            override fun status(code: String, guidance: String) = Unit
            override fun inputReady(canAttachImage: Boolean) { if (canAttachImage) ready.countDown() }
        }).use { session ->
            assertTrue(ready.await(2, SECONDS))
            val failure = runCatching { gateway.attachImage(pane, session, upload(byteArrayOf(1, 2, 3))) { _, _ -> } }.exceptionOrNull() as GatewayFailure
            assertEquals("image_prefix_pending", failure.code)
            assertEquals("터미널 입력을 마친 뒤 파일을 다시 첨부하세요.", failure.guidance)
        }
    }

    @Test fun uploadTimeoutExplainsLowRateWithoutChangingErrorCode() {
        val defaultGuidance = "파일을 올리는 데 시간이 너무 오래 걸렸습니다."
        val cases = listOf(
            null to defaultGuidance,
            "low_upload_rate" to "연결이 너무 느려 영상 업로드를 중단했습니다. 더 빠른 네트워크에서 다시 시도하세요.",
            "other" to defaultGuidance,
        )
        for ((reason, guidance) in cases) {
            val error = JSONObject().put("code", "image_upload_timeout").put("reason", reason)
            Response.Builder().request(Request.Builder().url("https://localhost/api/pane/image").build())
                .protocol(Protocol.HTTP_1_1).code(408).message("Request Timeout")
                .body(JSONObject().put("error", error).toString().toResponseBody()).build().use { response ->
                    val failure = runCatching { expectResponse(response, Stage.HERDR) }.exceptionOrNull() as GatewayFailure
                    assertEquals("image_upload_timeout", failure.code)
                    assertEquals(408, failure.httpStatus)
                    assertEquals(guidance, failure.guidance)
                }
        }
    }

    @Test fun usesResponseNonceOnceAndRefillsAfterExplicitRejection() = Fixture.run {
        val nextNonce = AppSignature.b64url(ByteArray(24) { 42 })
        server.enqueue(MockResponse().setBody("""{"text":"{}"}""").setHeader(AppSignature.NEXT_NONCE, nextNonce))
        assertEquals("{}", gateway.readKeybindings("local", null))
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
        assertEquals("/api/keybindings?hostId=local", server.takeRequest(2, SECONDS)?.path)
        server.enqueue(appError(401, "app_nonce_invalid"))
        next("""{"text":"{}"}""")
        assertEquals("{}", gateway.readKeybindings("local", null))
        assertTrue(server.takeRequest(2, SECONDS)!!.getHeader("Signature-Input")!!.contains("nonce=\"$nextNonce\""))
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
        assertFalse(server.takeRequest(2, SECONDS)!!.getHeader("Signature-Input")!!.contains("nonce=\"$nextNonce\""))
    }

    @Test fun parallelRequestsConsumeDifferentResponseNonces() = Fixture.run {
        val issued = AppSignature.b64url(ByteArray(24) { 42 })
        server.enqueue(MockResponse().setBody("""{"text":"{}"}""").setHeader(AppSignature.NEXT_NONCE, issued))
        gateway.readKeybindings("local", null)
        takeProtected()
        repeat(2) { next("""{"text":"{}"}""") }
        coroutineScope {
            val a = async { gateway.readKeybindings("local", null) }
            val b = async { gateway.readKeybindings("local", null) }
            assertEquals("{}", a.await())
            assertEquals("{}", b.await())
        }
        val requests = List(2) { takeProtected()!!.getHeader("Signature-Input")!! }
        assertEquals(1, requests.count { it.contains("nonce=\"$issued\"") })
        assertNotEquals(requests[0], requests[1])
    }

    @Test fun correctsChallengeClockAndDistinguishesHoldFromRevocation() = Fixture.run {
        challengeOverrides.add(appError(401, "app_clock_skew", 1_700_000_100))
        next("""{"text":"{}"}""")
        assertEquals("{}", gateway.readKeybindings("local", null))
        val first = server.takeRequest(2, SECONDS)!!
        val retry = server.takeRequest(2, SECONDS)!!
        assertTrue(first.getHeader("Signature-Input")!!.contains("created=1700000000;"))
        assertTrue(retry.getHeader("Signature-Input")!!.contains("created=1700000100;"))
        assertNotEquals(first.getHeader("Signature-Input"), retry.getHeader("Signature-Input"))
        takeProtected()
        for ((status, code) in listOf(503 to "app_auth_unavailable", 401 to "unauthenticated")) {
            challengeOverrides.add(appError(status, code))
            val failure = runCatching { gateway.readKeybindings("local", null) }.exceptionOrNull() as GatewayFailure
            assertEquals(code, failure.code)
        }
        challengeOverrides.add(appError(429, "app_rate_limited").setHeader("Retry-After", "61"))
        val failures = LinkedBlockingQueue<GatewayFailure>()
        gateway.graphics(object : WebSocketListener() {
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                failures.add(socketHandshakeFailure(t, response))
            }
        })
        val limited = failures.poll(2, SECONDS)!!
        assertEquals("app_rate_limited", limited.code)
        assertEquals(61L, limited.retryAfterSeconds)
    }

    @Test fun signsSelfRevocationAndDoesNotReplayAfterResponseLoss() = Fixture.run {
        next("", 204)
        gateway.revokeDevice()
        val request = takeProtected()!!
        assertEquals("DELETE", request.method)
        assertEquals(AppSignature.DEVICE, request.path)
        assertEquals("Beardr $TEST_TOKEN", request.getHeader("Authorization"))
        assertNotNull(request.getHeader("Signature"))
        assertEquals(0L, request.bodySize)
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST))
        assertTrue(runCatching { gateway.revokeDevice() }.exceptionOrNull() is IOException)
        assertEquals(AppSignature.DEVICE, takeProtected()?.path)
        assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
    }

    @Test fun hostRemovalAttemptsSignedRevokeBeforeRemovingLocalCredentials() = Fixture.run {
        val outcomes = listOf(
            MockResponse().setResponseCode(204) to HostRemoval.REVOKED,
            appError(401, "unauthenticated") to HostRemoval.REVOKED,
            MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST) to HostRemoval.UNCONFIRMED,
            appError(503, "app_auth_unavailable") to HostRemoval.UNCONFIRMED,
            appError(401, "app_clock_skew") to HostRemoval.UNCONFIRMED,
            MockResponse().setResponseCode(401) to HostRemoval.UNCONFIRMED,
            MockResponse().setResponseCode(401).setHeader("WWW-Authenticate", "Beardr") to HostRemoval.UNCONFIRMED,
        )
        for ((response, expected) in outcomes) {
            server.enqueue(response)
            var removed = false
            val outcome = removeHostCredentials(gateway::revokeDevice, remove = {
                val request = requireNotNull(takeProtected())
                assertEquals("DELETE", request.method)
                assertEquals(AppSignature.DEVICE, request.path)
                assertNotNull(request.getHeader("Signature"))
                assertFalse(removed)
                removed = true
            })
            assertEquals(expected, outcome)
            assertTrue(removed)
        }
    }

    @Test fun hostRemovalAcceptsAnAlreadyRevokedChallengeWithoutSendingDelete() = Fixture.run {
        challengeOverrides.add(appError(401, "unauthenticated"))
        var removed = false
        assertEquals(HostRemoval.REVOKED, removeHostCredentials(gateway::revokeDevice, remove = { removed = true }))
        assertTrue(removed)
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
        assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
    }

    @Test fun hostRemovalIsUnconfirmedForLegacyOrMissingCredentialsWithoutSendingARequest() = Fixture.run {
        for ((credential, code) in listOf(StoredCredential.Legacy to "app_repair_required", null to "unauthenticated")) {
            store.credential = credential
            val freshAuth = SignedGatewayAuth(host, store, keys::signer)
            var removeCalls = 0
            val outcome = gatewayWith(freshAuth).use { client ->
                removeHostCredentials(revoke = {
                    try {
                        client.revokeDevice()
                        fail("Expected a local credential failure")
                    } catch (failure: GatewayFailure) {
                        assertEquals(code, failure.code)
                        assertNull(failure.httpStatus)
                        throw failure
                    }
                }, remove = {
                    removeCalls++
                    assertSame(credential, store.credential)
                    store.credential = null
                })
            }
            assertEquals(HostRemoval.UNCONFIRMED, outcome)
            assertEquals(1, removeCalls)
            assertNull(store.credential)
            assertEquals(0, server.requestCount)
        }
    }

    @Test fun hostRemovalTimesOutAndStillRemovesLocalCredentials() = runBlocking {
        val order = mutableListOf<String>()
        val outcome = removeHostCredentials(
            revoke = { try { awaitCancellation() } finally { order.add("cancelled") } },
            remove = { order.add("removed") },
            timeoutMillis = 100,
        )
        assertEquals(HostRemoval.UNCONFIRMED, outcome)
        assertEquals(listOf("cancelled", "removed"), order)
    }

    @Test fun hostRemovalDoesNotReportSuccessWhenLocalRemovalFails() = runBlocking {
        assertEquals(HostRemoval.LOCAL_FAILURE,
            removeHostCredentials(revoke = {}, remove = { throw IOException("test disk failure") }))
    }

    @Test fun neverFollowsRedirectOrRetriesBodyless503() = Fixture.run {
        server.enqueue(MockResponse().setResponseCode(302).setHeader("Location", "/api/build"))
        assertNotNull(runCatching { gateway.readKeybindings("local", null) }.exceptionOrNull())
        assertEquals("/api/keybindings?hostId=local", takeProtected()?.path)
        server.enqueue(appError(503, "app_auth_unavailable").setHeader("Retry-After", "0"))
        val hold = runCatching { gateway.readKeybindings("local", null) }.exceptionOrNull() as GatewayFailure
        assertEquals("app_auth_unavailable", hold.code)
        assertEquals("/api/keybindings?hostId=local", takeProtected()?.path)
        assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
    }

    @Test fun graphicsAttachUsesZlibOnlyAfterGatewayAdvertisesIt() = Fixture.run {
        for (advertised in listOf(false, true, false)) {
            nextSession(if (advertised) """["graphics-zlib"]""" else null)
            gateway.refreshCapabilities()
            val messages = Channel<JSONObject>(Channel.UNLIMITED)
            server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, text: String) { messages.trySend(JSONObject(text)) }
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
            }))
            coroutineScope {
                val graphics = GraphicsConnection(this, {}, { _, _, _ -> error("Unexpected scene") }, {})
                try {
                    graphics.select(gateway, Pane("local", "terminal", "test", "pane"))
                    graphics.resize(GraphicsGeometry(80, 24, 10, 17))
                    graphics.attached()
                    val attach = withTimeout(3000) { messages.receive() }
                    assertEquals("graphics-attach", attach.getString("type"))
                    assertEquals(advertised, attach.has("assetCompression"))
                    if (advertised) assertEquals("zlib", attach.getString("assetCompression"))
                } finally { graphics.detach(); messages.close() }
            }
        }
    }

    private fun graphicsPacket(id: String): okio.ByteString {
        val metadata = """{"cols":80,"rows":24,"cellWidth":10,"cellHeight":17,"visible":true,
            "more":false,"placements":[],"assets":[],"omitted":[],"retained":["$id"]}""".toByteArray()
        return ByteBuffer.allocate(4 + metadata.size).order(ByteOrder.LITTLE_ENDIAN)
            .putInt(metadata.size).put(metadata).array().toByteString()
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun idleGraphicsParsesWithoutRunningTheConsumerDispatcher() = Fixture.run {
        nextSession("""["graphics-window"]""")
        gateway.refreshCapabilities()
        val sockets = Channel<WebSocket>(1)
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                if (JSONObject(text).getString("type") == "graphics-attach") sockets.trySend(webSocket)
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        val dispatcher = StandardTestDispatcher()
        val parsed = Channel<GraphicsFrame>(1)
        val scope = CoroutineScope(dispatcher + Job())
        val graphics = GraphicsConnection(scope, {}, { _, _, _ -> error("Dispatcher was not resumed") }, {},
            parse = { bytes, zlib -> GraphicsFrame.parse(bytes.toByteArray(), zlib).also { parsed.trySend(it) } })
        try {
            graphics.select(gateway, Pane("local", "terminal", "test", "pane"))
            graphics.resize(GraphicsGeometry(80, 24, 10, 17))
            graphics.attached()
            val socket = withTimeout(3000) {
                var ready: WebSocket?
                do {
                    dispatcher.scheduler.runCurrent()
                    ready = sockets.tryReceive().getOrNull()
                    if (ready == null) delay(10)
                } while (ready == null)
                ready
            }
            assertTrue(socket.send(graphicsPacket("first")))
            // Do not run the dispatcher: parsing must finish on the receiver.
            assertEquals(setOf("first"), withTimeout(3000) { parsed.receive() }.retained)
        } finally {
            graphics.detach()
            scope.coroutineContext[Job]?.cancel()
            dispatcher.scheduler.runCurrent()
        }
    }

    private fun pngGraphicsPacket(): okio.ByteString {
        val png = ByteBuffer.allocate(33).putLong(0x89504e470d0a1a0auL.toLong()).putInt(13).putInt(0x49484452)
            .putInt(4).putInt(3).array()
        val metadata = """{"cols":2,"rows":3,"cellWidth":12,"cellHeight":20,"visible":true,"more":false,
            "placements":[{"id":"a","col":0,"row":0,"cols":1,"rows":1,"sourceX":0,"sourceY":0,"sourceWidth":4,
            "sourceHeight":3,"offsetX":0,"offsetY":0,"z":0}],
            "assets":[{"id":"a","format":2,"width":4,"height":3,"byteLength":33}],"retained":[],"omitted":[]}""".toByteArray()
        return ByteBuffer.allocate(4 + metadata.size + png.size).order(ByteOrder.LITTLE_ENDIAN)
            .putInt(metadata.size).put(metadata).put(png).array().toByteString()
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun aDecodedFrameIsReleasedWhenTheScopeIsCancelledBeforeItsConsumerStarts() = Fixture.run {
        nextSession("""["graphics-window"]""")
        gateway.refreshCapabilities()
        val sockets = Channel<WebSocket>(1)
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                if (JSONObject(text).getString("type") == "graphics-attach") sockets.trySend(webSocket)
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        val recycled = java.util.concurrent.atomic.AtomicInteger()
        val decoded = java.util.concurrent.CountDownLatch(1)
        val decoder = object : PngDecoder {
            override fun decode(bytes: ByteArray, asset: GraphicsAsset) = object : DecodedImage {
                override fun upload() = Unit
                override fun recycle() { recycled.incrementAndGet() }
            }.also { decoded.countDown() }
        }
        val dispatcher = StandardTestDispatcher()
        val scope = CoroutineScope(dispatcher + Job())
        val graphics = GraphicsConnection(scope, {}, { _, _, _ -> error("Dispatcher was not resumed") }, {},
            decoder = { decoder })
        try {
            graphics.select(gateway, Pane("local", "terminal", "test", "pane"))
            graphics.resize(GraphicsGeometry(80, 24, 10, 17))
            graphics.attached()
            val socket = withTimeout(3000) {
                var ready: WebSocket?
                do {
                    dispatcher.scheduler.runCurrent()
                    ready = sockets.tryReceive().getOrNull()
                    if (ready == null) delay(10)
                } while (ready == null)
                ready
            }
            assertTrue(socket.send(pngGraphicsPacket()))
            assertTrue(decoded.await(3, SECONDS))
            // The consumer is queued on the dispatcher but has not started: cancel the scope first.
            scope.coroutineContext[Job]?.cancel()
            dispatcher.scheduler.runCurrent()
            assertEquals(1, recycled.get())
        } finally {
            graphics.detach()
            dispatcher.scheduler.runCurrent()
        }
    }

    @Test fun aFrameParsedWhileTheConsumerIsCancelledIsReleased() = Fixture.run {
        nextSession("""["graphics-window"]""")
        gateway.refreshCapabilities()
        server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                if (JSONObject(text).getString("type") == "graphics-attach") {
                    webSocket.send(pngGraphicsPacket())
                    webSocket.send(pngGraphicsPacket())
                }
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
        }))
        val recycled = java.util.concurrent.atomic.AtomicInteger()
        val decoder = object : PngDecoder {
            override fun decode(bytes: ByteArray, asset: GraphicsAsset) = object : DecodedImage {
                override fun upload() = Unit
                override fun recycle() { recycled.incrementAndGet() }
            }
        }
        val parsing = java.util.concurrent.CountDownLatch(1)
        val proceed = java.util.concurrent.CountDownLatch(1)
        val calls = java.util.concurrent.atomic.AtomicInteger()
        val renders = Channel<(GraphicsResult?) -> Unit>(Channel.UNLIMITED)
        withTimeout(10000) {
            coroutineScope {
                val graphics = GraphicsConnection(this, {}, { _, _, done -> renders.trySend(done) }, {},
                    parse = { bytes, zlib ->
                        // The second parse runs on the consumer's worker and is held until the consumer is cancelled.
                        if (calls.incrementAndGet() == 2) { parsing.countDown(); proceed.await(5, SECONDS) }
                        GraphicsFrame.parse(bytes.toByteArray(), zlib, decoder)
                    })
                try {
                    graphics.select(gateway, Pane("local", "terminal", "test", "pane"))
                    graphics.resize(GraphicsGeometry(80, 24, 10, 17))
                    graphics.attached()
                    val finishFirst = renders.receive()
                    finishFirst(GraphicsResult(emptySet(), false, setOf("a")))
                    withContext(Dispatchers.IO) { assertTrue(parsing.await(5, SECONDS)) }
                    graphics.detach()
                    proceed.countDown()
                    withContext(Dispatchers.IO) {
                        val end = System.nanoTime() + 5_000_000_000L
                        // The first frame went to the renderer (never applied here); only the second is ours to free.
                        while (recycled.get() < 1 && System.nanoTime() < end) Thread.sleep(10)
                    }
                    assertEquals(1, recycled.get())
                } finally {
                    proceed.countDown()
                    graphics.detach()
                }
            }
        }
    }

    @Test fun graphicsWaitsForRenderAndSuppressesAckWhenPaneChanges() = Fixture.run {
        nextSession("""["graphics-window"]""")
        gateway.refreshCapabilities()
        fun endpoint(second: String? = null) = Channel<String>(Channel.UNLIMITED).also { events ->
            server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, text: String) {
                    val message = JSONObject(text)
                    val type = message.getString("type")
                    events.trySend(type)
                    if (type == "graphics-attach") {
                        if (!message.optBoolean("packetWindow")) events.trySend("no-window")
                        webSocket.send(graphicsPacket(message.getString("terminalId")))
                        second?.let { webSocket.send(graphicsPacket(it)) }
                    }
                }
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    events.trySend("close")
                    webSocket.close(code, null)
                }
            }))
        }
        val old = endpoint("old-queued")
        val replacement = endpoint("unfinished")
        val result = GraphicsResult(emptySet(), false, emptySet())
        val rendered = mutableListOf<String>()
        val queued = Channel<Unit>(Channel.UNLIMITED)
        withTimeout(5000) {
            coroutineScope {
                val renders = Channel<Pair<String, (GraphicsResult?) -> Unit>>(Channel.UNLIMITED)
                val graphics = GraphicsConnection(this, {}, { _, frame, done ->
                    val id = frame.retained.single()
                    rendered.add(id)
                    renders.trySend(id to done)
                }, {}, onPacketQueued = { queued.trySend(Unit) })
                try {
                    graphics.select(gateway, Pane("local", "old", "old", "old"))
                    graphics.resize(GraphicsGeometry(80, 24, 10, 17))
                    graphics.attached()
                    assertEquals("graphics-attach", old.receive())
                    val (oldScene, finishOld) = renders.receive()
                    assertEquals("old", oldScene)
                    // Confirm that the socket's second packet is in the inbox
                    // while the first render is still waiting for its callback.
                    queued.receive()
                    assertTrue(old.tryReceive().isFailure)
                    assertTrue(renders.tryReceive().isFailure)

                    graphics.select(gateway, Pane("local", "new", "new", "new"))
                    graphics.attached()
                    assertEquals("graphics-attach", replacement.receive())
                    val (newScene, finishNew) = renders.receive()
                    assertEquals("new", newScene)
                    finishOld(result)
                    assertEquals("close", old.receive()) // The old socket must close without ACKing.
                    assertTrue(replacement.tryReceive().isFailure)
                    finishNew(result)
                    assertEquals("graphics-ack", replacement.receive())
                    // Neither the unfinished old render nor its queued packet may
                    // be consumed on the replacement socket.
                    assertEquals("unfinished", renders.receive().first)
                    // Never call the last render callback. Detach must cancel the consumer
                    // so the test scope can finish, and it still owes no ACK for this scene.
                    graphics.detach()
                    assertEquals("close", replacement.receive())
                } finally {
                    graphics.detach()
                    renders.close()
                    queued.close()
                    old.close()
                    replacement.close()
                }
            }
        }
        assertEquals(listOf("old", "new", "unfinished"), rendered)
    }

    @Test fun websocketDoesNotReplayAnUpgradeAfterGatewayClockHold() = Fixture.run {
        server.enqueue(appError(503, "app_auth_unavailable"))
        val failures = LinkedBlockingQueue<GatewayFailure>()
        gateway.graphics(object : WebSocketListener() {
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                failures.add(socketHandshakeFailure(t, response))
            }
        })
        assertEquals("app_auth_unavailable", failures.poll(2, SECONDS)?.code)
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
        assertEquals("/api/graphics", server.takeRequest(2, SECONDS)?.path)
        assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
    }

    @Test fun websocket503ProxyRetryReplaysOnlyOnceAndNonceRejectionReSigns() = Fixture.run {
        server.enqueue(appError(503, "app_auth_unavailable").setHeader("Retry-After", "0"))
        server.enqueue(appError(401, "app_nonce_invalid"))
        server.enqueue(appError(503, "app_auth_unavailable"))
        val failures = LinkedBlockingQueue<GatewayFailure>()
        gateway.graphics(object : WebSocketListener() {
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                failures.add(socketHandshakeFailure(t, response))
            }
        })
        assertEquals("app_auth_unavailable", failures.poll(2, SECONDS)?.code)
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
        val first = requireNotNull(server.takeRequest(2, SECONDS))
        val replay = requireNotNull(server.takeRequest(2, SECONDS))
        assertEquals("/api/graphics", first.path)
        assertEquals(first.path, replay.path)
        assertEquals(first.getHeader("Signature-Input"), replay.getHeader("Signature-Input"))
        assertEquals(first.getHeader("Signature"), replay.getHeader("Signature"))
        assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
        val fresh = requireNotNull(server.takeRequest(2, SECONDS))
        assertEquals(first.path, fresh.path)
        assertNotEquals(first.getHeader("Signature-Input"), fresh.getHeader("Signature-Input"))
        assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
    }

    @Test fun publicOriginSocketsUseFreshChallengesEvenWithAResponseNonceAvailable() = Fixture.run {
        checkSignedSockets()
    }

    @Test fun lanSocketsUseTheSamePinnedTlsAsHttp() {
        val cert = HeldCertificate.Builder().build()
        val pin = MessageDigest.getInstance("SHA-256").digest(cert.keyPair.public.encoded).toHex()
        Fixture.run(pin, cert) { checkSignedSockets() }
    }

    private suspend fun Fixture.checkSignedSockets() {
        val httpNonce = AppSignature.b64url(ByteArray(24) { 72 })
        server.enqueue(MockResponse().setBody("""{"text":"{}"}""").setHeader(AppSignature.NEXT_NONCE, httpNonce))
        gateway.readKeybindings("local", null)
        takeProtected()
        val inputs = mutableSetOf<String>()
        for (path in listOf("/api/graphics", "/api/ws", "/api/graphics")) {
            val peerClosed = CountDownLatch(1)
            server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) }
                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) { peerClosed.countDown() }
            }))
            val stop: () -> Unit = if (path == "/api/graphics") {
                val ws = gateway.graphics(object : WebSocketListener() {})
                fun close() { ws.close(1000, null) }
                ::close
            } else {
                val session = gateway.attach(Pane("local", "t1", "test", "w1:p1"), 80, 24, object : Gateway.Session.Callbacks {
                    override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = consume()
                    override fun status(code: String, guidance: String) = Unit
                })
                session::close
            }
            try {
                assertEquals(AppSignature.CHALLENGE, server.takeRequest(2, SECONDS)?.path)
                val request = server.takeRequest(2, SECONDS)!!
                assertEquals(path, request.path)
                assertEquals(host.origin, request.getHeader("Beardr-Origin"))
                assertNull(request.getHeader("Origin"))
                if (host.fingerprint != null) assertEquals(TlsVersion.TLS_1_3, request.handshake?.tlsVersion)
                val input = request.getHeader("Signature-Input")!!
                assertTrue(input.endsWith("tag=\"beardr-app-ws-v1\""))
                assertFalse(input.contains(httpNonce))
                assertTrue(inputs.add(input))
            } finally { stop() }
            assertTrue(peerClosed.await(2, SECONDS))
        }
        next("""{"text":"{}"}""")
        gateway.readKeybindings("local", null)
        assertTrue(server.takeRequest(2, SECONDS)!!.getHeader("Signature-Input")!!.contains(httpNonce))
    }

    @Test fun publicOriginPreservesPairingAndProxyErrorCodes() = Fixture.run {
        for ((status, code) in listOf(403 to "pairing_not_open", 403 to "invalid_origin", 408 to "request_body_timeout")) {
            next("""{"error":{"code":"$code"}}""", status)
            val input = Pairing.manual(host.origin, "012345")!!
            val failure = runCatching { gateway.list(input) {} }.exceptionOrNull() as GatewayFailure
            assertEquals(code, failure.code)
            assertEquals(status, failure.httpStatus)
            assertEquals(AppSignature.PAIR, takeProtected()?.path)
        }
    }

    @Test fun reportsUnsupportedChallengeAndLostPairingResponseWithoutResending() = Fixture.run {
        val input = Pairing.manual(host.origin, "012345")!!
        challengeOverrides.add(MockResponse().setResponseCode(404))
        val unsupported = runCatching { gateway.list(input) {} }.exceptionOrNull() as GatewayFailure
        assertEquals("app_auth_unsupported", unsupported.code)
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST))
        val lost = runCatching { gateway.list(input) {} }.exceptionOrNull() as GatewayFailure
        assertEquals("pairing_result_unknown", lost.code)
        assertEquals(AppSignature.PAIR, takeProtected()?.path)
        assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
    }

    private fun appError(status: Int, code: String, time: Long? = null): MockResponse = MockResponse()
        .setResponseCode(status).setHeader("WWW-Authenticate", "Beardr")
        .setBody(JSONObject().put("error", JSONObject().put("code", code).put("server_time", time)).toString())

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
