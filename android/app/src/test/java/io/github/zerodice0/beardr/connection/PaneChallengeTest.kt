package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.GraphicsResult
import io.github.zerodice0.beardr.HostConnection
import io.github.zerodice0.beardr.storage.CredentialStore
import io.github.zerodice0.beardr.storage.DeviceSigner
import io.github.zerodice0.beardr.storage.StoredCredential
import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit.SECONDS
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import okhttp3.CipherSuite
import okhttp3.Handshake
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.TlsVersion
import org.junit.Assert.*
import org.junit.Test

class PaneChallengeTest {
    private val host = HostIdentity.parse("https://fixture.test")!!
    private val keys = TestDeviceKeys()
    private val store = TestCredentialStore(keys)
    private val budget = PaneChallengeBudget()
    private var now = 1_000L
    private val prefetched = AppSignature.b64url(ByteArray(24) { 1 })
    private val fresh = AppSignature.b64url(ByteArray(24) { 2 })
    private var challenges = 0

    private fun newAuth(target: HostIdentity = host, credentials: CredentialStore = store,
        signer: (String, Boolean) -> DeviceSigner = keys::signer) =
        SignedGatewayAuth(target, credentials, signer, elapsed = { now }, wallSeconds = { 1_700_000_000L },
            challengeBudget = budget)
            .apply { restore() }

    private fun reply(request: Request, code: Int, text: String = "") = Response.Builder().request(request)
        .protocol(Protocol.HTTP_1_1).code(code).message("fixture")
        .handshake(Handshake.get(TlsVersion.TLS_1_3, CipherSuite.TLS_AES_128_GCM_SHA256, emptyList(), emptyList()))
        .header("WWW-Authenticate", "Beardr").body(text.toResponseBody()).build()

    private fun challenge(request: Request, value: String): Response {
        assertEquals("POST", request.method)
        assertEquals(AppSignature.CHALLENGE, request.url.encodedPath)
        assertTrue(request.header("Signature-Input")!!.contains("tag=\"beardr-app-challenge-v1\""))
        challenges++
        return reply(request, 200, """{"nonce":"$value","server_time":1700000000,"expires_in":60}""")
    }

    private fun warm(auth: SignedGatewayAuth): PaneChallenge = auth.beginPaneChallenge()!!.also { ticket ->
        assertNull(auth.beginPaneChallenge())
        auth.fetchPaneChallenge(ticket) { challenge(it, prefetched) }
    }

    private fun upgrade(auth: SignedGatewayAuth, ticket: PaneChallenge?, target: HostIdentity = host, path: String = "/api/ws",
        send: (Request) -> Response = { challenge(it, fresh) }): List<String> {
        val request = Request.Builder().url(target.origin + path).tag(PaneChallenge::class.java, ticket).build()
        val signatureInputs = mutableListOf<String>()
        auth.execute(request, send) { signed ->
            val signatureInput = signed.header("Signature-Input")!!
            assertTrue(signatureInput.contains("tag=\"beardr-app-ws-v1\""))
            assertNotNull(signed.header("Signature"))
            signatureInputs += signatureInput
            reply(signed, 101)
        }.close()
        return signatureInputs
    }

    private fun assertNonce(nonce: String, signatures: List<String>) {
        assertEquals(1, signatures.size)
        assertTrue(signatures.single().contains("nonce=\"$nonce\""))
    }

    @Test fun prefetchedChallengeIsOnlyUsedByTheSelectedTextUpgradeAndOnlyOnce() {
        val auth = newAuth()
        val ticket = warm(auth)
        assertNonce(fresh, upgrade(auth, null))
        assertSame(ticket, auth.selectPaneChallenge())
        assertNonce(fresh, upgrade(auth, ticket, path = "/api/graphics"))
        assertNonce(prefetched, upgrade(auth, ticket) { error("Unexpected challenge on the selected upgrade") })
        assertNonce(fresh, upgrade(auth, ticket))
        assertEquals(4, challenges)
    }

    @Test fun initialChallengeIsReservedForItsPaneAndSkipsTheUpgradeChallengeWhenReady() {
        val auth = newAuth()
        val ticket = checkNotNull(auth.beginPaneChallenge(forInitialPane = true))
        assertNull(auth.selectPaneChallenge())
        assertNull(auth.beginPaneChallenge())
        auth.fetchPaneChallenge(ticket) { challenge(it, prefetched) }
        assertNull(auth.selectPaneChallenge())
        assertSame(ticket, auth.readyPaneChallenge(ticket))
        assertNonce(prefetched, upgrade(auth, ticket) { error("The initial selection already has a ready challenge") })
        assertEquals(1, challenges)
        assertNull(auth.readyPaneChallenge(ticket))
        assertNotNull(auth.beginPaneChallenge())
    }

    @Test fun initialAttachAbandonsAnInFlightChallengeWithoutWaitingForItsReply() {
        val auth = newAuth()
        val ticket = checkNotNull(auth.beginPaneChallenge(forInitialPane = true))
        var cancelled = false
        assertTrue(ticket.bind { cancelled = true })
        auth.fetchPaneChallenge(ticket) { request ->
            val ready = auth.readyPaneChallenge(ticket)
            assertNull(ready)
            assertTrue(cancelled)
            assertNonce(fresh, upgrade(auth, ready))
            challenge(request, prefetched)
        }
        assertNull(auth.readyPaneChallenge(ticket))
        assertNull(auth.beginPaneChallenge()) // A sent but abandoned speculative request may have minted a nonce.
        assertEquals(2, challenges)
    }

    @Test fun expiredOrReplacedInitialTicketCannotAffectAnotherMenuSelection() {
        val auth = newAuth()
        val old = checkNotNull(auth.beginPaneChallenge(forInitialPane = true))
        auth.fetchPaneChallenge(old) { challenge(it, prefetched) }
        now += PaneChallenge.MAX_AGE_MS
        assertNull(auth.readyPaneChallenge(old))
        now += 70_000
        val replacement = warm(auth)
        assertNull(auth.readyPaneChallenge(old))
        assertSame(replacement, auth.selectPaneChallenge())
        assertNonce(prefetched, upgrade(auth, replacement))
        assertEquals(2, challenges)
    }

    @Test fun prefetchedChallengeCannotBeUsedByAnotherHostOrCredential() {
        val auth = newAuth()
        val ticket = warm(auth)
        assertSame(ticket, auth.selectPaneChallenge())
        val otherHost = HostIdentity.parse("https://other.test")!!
        assertNonce(fresh, upgrade(newAuth(otherHost), ticket, otherHost))
        val otherCredentials = TestCredentialStore(keys).apply {
            credential = StoredCredential.App(TEST_HOST_ID, "21".repeat(16),
                (credential as StoredCredential.App).keyId, "12".repeat(32))
        }
        assertNonce(fresh, upgrade(newAuth(credentials = otherCredentials), ticket))
        assertNonce(prefetched, upgrade(auth, ticket))
    }

    @Test fun prefetchedChallengeExpiresEarlyEvenAfterPaneSelection() {
        val auth = newAuth()
        val ticket = warm(auth)
        now += PaneChallenge.MAX_AGE_MS - 1
        assertSame(ticket, auth.selectPaneChallenge())
        now++
        assertNonce(fresh, upgrade(auth, ticket))
    }

    @Test fun discardingAPaneChallengeDropsTheValueAndAnyLateResponse() {
        val auth = newAuth()
        val ticket = auth.beginPaneChallenge()!!
        var cancelled = false
        assertTrue(ticket.bind { cancelled = true })
        auth.fetchPaneChallenge(ticket) {
            auth.discardPaneChallenge()
            challenge(it, prefetched)
        }
        assertTrue(cancelled)
        assertNull(auth.selectPaneChallenge())
        assertNonce(fresh, upgrade(auth, ticket))
        // A cancelled call may have issued a nonce, so repeated cancellations cannot fill the server's quota.
        assertNull(auth.beginPaneChallenge())
        now += 70_000
        val ready = warm(auth)
        assertSame(ready, auth.selectPaneChallenge())
        auth.discardPaneChallenge(ready)
        assertNonce(fresh, upgrade(auth, ready))
    }

    @Test fun replacingGatewayDiscardsTheTicketAndDoesNotMintAnotherNonceOnReturn() {
        val current = newAuth()
        val ticket = warm(current)
        val connection = HostConnection<Gateway>()
        connection.replace { Gateway(host, current) }
        assertSame(ticket, current.selectPaneChallenge())
        val otherHost = HostIdentity.parse("https://other.test")!!
        val other = newAuth(otherHost)
        connection.replace { Gateway(otherHost, other) }
        assertNonce(fresh, upgrade(current, ticket))
        assertNotNull(other.beginPaneChallenge())
        val returned = newAuth()
        connection.replace { Gateway(host, returned) }
        assertNull(returned.beginPaneChallenge())
        now += 70_000
        assertNotNull(returned.beginPaneChallenge())
        connection.close()
    }

    @Test fun failedOrUnfinishedPaneChallengeFallsBackToOnDemand() {
        val auth = newAuth()
        val unfinished = auth.beginPaneChallenge()!!
        assertNull(auth.selectPaneChallenge())
        auth.fetchPaneChallenge(unfinished) { error("Cancelled prefetch should not send") }
        val failed = auth.beginPaneChallenge()!!
        auth.fetchPaneChallenge(failed) { throw IOException("offline") }
        assertNull(auth.selectPaneChallenge())
        assertNonce(fresh, upgrade(auth, failed))
        assertEquals(1, challenges)
    }

    @Test fun discardDuringKeystoreSigningForcesFreshAuthentication() {
        var beforeSign: (() -> Unit)? = null
        val auth = newAuth(signer = { id, create ->
            val signer = keys.signer(id, create)
            object : DeviceSigner by signer {
                override fun sign(message: ByteArray): ByteArray {
                    beforeSign?.also { beforeSign = null }?.invoke()
                    return signer.sign(message)
                }
            }
        })
        val ticket = warm(auth)
        assertSame(ticket, auth.selectPaneChallenge())
        beforeSign = { auth.discardPaneChallenge() }
        assertNonce(fresh, upgrade(auth, ticket))
        assertEquals(2, challenges)
    }

    @Test fun discardingAfterCommitDoesNotRetractAnAlreadyRequestedUpgrade() {
        val auth = newAuth()
        val ticket = warm(auth)
        assertSame(ticket, auth.selectPaneChallenge())
        val request = Request.Builder().url(host.origin + "/api/ws").tag(PaneChallenge::class.java, ticket).build()
        auth.execute(request, { error("Committed upgrade must not fetch another nonce") }) { signed ->
            auth.discardPaneChallenge()
            assertNonce(prefetched, listOf(signed.header("Signature-Input")!!))
            reply(signed, 101)
        }.use { assertEquals(101, it.code) }
        assertNonce(fresh, upgrade(auth, ticket))
    }

    @Test fun rePairingInvalidatesTheOldTicketAndUsesTheNewRegistration() {
        val auth = newAuth()
        val oldTicket = warm(auth)
        assertSame(oldTicket, auth.selectPaneChallenge())
        val device = "12".repeat(16)
        val token = "34".repeat(32)
        assertTrue(auth.pair(PairingInput(host, "123456", PairingKind.CODE, external = false)) { request ->
            when (request.url.encodedPath) {
                AppSignature.CHALLENGE -> challenge(request, fresh)
                AppSignature.PAIR -> reply(request, 201,
                    """{"device_id":"$device","token":"$token","idle_timeout_seconds":7776000}""")
                else -> error("Unexpected ${request.url.encodedPath}")
            }
        })
        assertNull(auth.selectPaneChallenge())
        val current = store.credential as StoredCredential.App
        assertEquals(device, current.deviceId)
        assertNotEquals(TEST_HOST_ID, current.hostId)
        val request = Request.Builder().url(host.origin + "/api/ws").tag(PaneChallenge::class.java, oldTicket).build()
        auth.execute(request, { challenge(it, fresh) }) { signed ->
            val signature = signed.header("Signature-Input")!!
            assertNonce(fresh, listOf(signature))
            assertTrue(signature.contains("keyid=\"${current.keyId}\""))
            reply(signed, 101)
        }.close()
    }

    @Test fun concurrentPrefetchesOnlyReserveOneTicketAndOneSend() {
        val auth = newAuth()
        val workers = Executors.newFixedThreadPool(2)
        try {
            val start = CountDownLatch(1)
            val candidates = List(2) { workers.submit<PaneChallenge?> {
                assertTrue(start.await(2, SECONDS))
                auth.beginPaneChallenge()
            } }
            start.countDown()
            val ticket = candidates.mapNotNull { it.get(2, SECONDS) }.single()
            val sending = CountDownLatch(1)
            val release = CountDownLatch(1)
            val fetch = workers.submit {
                auth.fetchPaneChallenge(ticket) { request ->
                    sending.countDown()
                    assertTrue(release.await(2, SECONDS))
                    challenge(request, prefetched)
                }
            }
            assertTrue(sending.await(2, SECONDS))
            try {
                workers.submit { auth.fetchPaneChallenge(ticket) { throw AssertionError("Duplicate challenge send") } }.get(2, SECONDS)
            } finally {
                release.countDown()
            }
            fetch.get(2, SECONDS)
            assertSame(ticket, auth.selectPaneChallenge())
            assertEquals(1, challenges)
        } finally {
            workers.shutdownNow()
        }
    }

    @Test fun lifecycleDiscardCancelsTheBoundPrefetchAndRejectsItsLateResponse() {
        val auth = newAuth()
        Gateway(host, auth).use { gateway ->
            val ticket = auth.beginPaneChallenge()!!
            var cancelled = false
            assertTrue(ticket.bind { cancelled = true })
            auth.fetchPaneChallenge(ticket) {
                // MainActivity.onPause calls this same synchronous gateway entry point.
                gateway.discardPaneChallenge()
                challenge(it, prefetched)
            }
            assertTrue(cancelled)
            assertNull(gateway.selectPaneChallenge())
            assertNonce(fresh, upgrade(auth, ticket))
        }
    }

    @Test fun detachingBeforeTheSurfaceIsReadyDiscardsTheSelectedMenuTicket() = checkDetach(forInitialPane = false)

    @Test fun detachingBeforeTheSurfaceIsReadyDiscardsTheInitialTicket() = checkDetach(forInitialPane = true)

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun checkDetach(forInitialPane: Boolean) {
        Dispatchers.setMain(StandardTestDispatcher())
        try {
            val auth = newAuth()
            Gateway(host, auth).use { gateway ->
                val ticket = checkNotNull(auth.beginPaneChallenge(forInitialPane))
                auth.fetchPaneChallenge(ticket) { challenge(it, prefetched) }
                if (!forInitialPane) assertSame(ticket, auth.selectPaneChallenge())
                val connection = TerminalConnection(object : TerminalConnection.Listener {
                    override fun invalidated(generation: Int) = Unit
                    override fun attaching(pane: Pane) = error("Surface is not ready")
                    override fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) = Unit
                    override fun status(code: String, guidance: String, retry: Boolean) = Unit
                    override fun inputReady(canAttachImage: Boolean) = Unit
                    override fun scrollOffset(offset: Long) = Unit
                    override fun clearGraphics(epoch: Long) = Unit
                    override fun renderGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit) = Unit
                    override fun graphicsStatus(message: String) = Unit
                })
                try {
                    connection.select(gateway, Pane("local", "terminal", "test", "pane"), {}, null, ticket = ticket)
                    connection.setForeground(true)
                    connection.setForeground(false)
                    assertFalse(ticket.bind { error("Detached ticket cannot be bound") })
                    assertNonce(fresh, upgrade(auth, ticket))
                } finally {
                    connection.destroy()
                }
            }
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test fun switchingProtocolsReleasesThePrefetchBudgetWithoutWaitingForExpiry() {
        val auth = newAuth()
        val ticket = warm(auth)
        assertSame(ticket, auth.selectPaneChallenge())
        assertFalse(budget.available(host, now))
        assertNonce(prefetched, upgrade(auth, ticket))
        assertTrue(budget.available(host, now))
        assertNotNull(auth.beginPaneChallenge())
    }

    @Test fun serverNonceRejectionRetriesWithFreshChallengeAndSignature() {
        val auth = newAuth()
        val ticket = warm(auth)
        assertSame(ticket, auth.selectPaneChallenge())
        val request = Request.Builder().url(host.origin + "/api/ws").tag(PaneChallenge::class.java, ticket).build()
        var count = 0
        auth.execute(request, { challenge(it, fresh) }) { signed ->
            val input = signed.header("Signature-Input")!!
            if (count++ == 0) {
                assertNonce(prefetched, listOf(input))
                reply(signed, 401, """{"error":{"code":"app_nonce_invalid"}}""")
            } else {
                assertNonce(fresh, listOf(input))
                reply(signed, 101)
            }
        }.use { assertEquals(101, it.code) }
        assertEquals(2, count)
    }
}
