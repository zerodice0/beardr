package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.HostConnection
import io.github.zerodice0.beardr.storage.CredentialStore
import io.github.zerodice0.beardr.storage.DeviceSigner
import io.github.zerodice0.beardr.storage.StoredCredential
import java.io.IOException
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
