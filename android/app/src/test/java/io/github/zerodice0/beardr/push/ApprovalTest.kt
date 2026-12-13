package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.GatewayFailure
import java.io.IOException
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

internal class ApprovalTest {
    @Test fun aLockedDeviceNeverSendsEvenWithAnExpiredOrLiveOffer() {
        assertEquals(ApprovalGate.Locked, approvalGate(false, 10, 100))
        assertEquals(ApprovalGate.Locked, approvalGate(false, 100, 100))
    }

    @Test fun anExpiredOfferIsNotSentAndALiveOneIs() {
        assertEquals(ApprovalGate.Go, approvalGate(true, 99, 100))
        assertEquals(ApprovalGate.Expired, approvalGate(true, 100, 100))
        assertEquals(ApprovalGate.Expired, approvalGate(true, 101, 100))
        assertEquals(ApprovalGate.Expired, approvalGate(true, 1, 0))
    }

    @Test fun detailsUseVisibleEscapesForControlCharactersAndUnicodeLookalikes() {
        assertEquals("""echo \u{202E}x\u{1B}[1m\u{9}\u{A0}\u{200D}\u{430}\u{1F600}\\u{202E}\n
next 한글""", approvalDisplay("echo \u202ex\u001b[1m\t\u00a0\u200dа😀\\u{202E}\nnext 한글"))
    }

    @Test fun onlyADisplayedAndCurrentReviewCanBeTakenOnce() {
        assertNull(ApprovalSelection<String>().take(true, 0))
        for ((unlocked, now) in listOf(false to 1L, true to 10L)) {
            val selection = ApprovalSelection<String>()
            selection.show("review", 10)
            assertNull(selection.take(unlocked, now))
            assertNull(selection.take(true, 1))
        }
        val selection = ApprovalSelection<String>()
        selection.show("old", 10)
        selection.clear()
        assertNull(selection.take(true, 1))
        selection.show("current", 10)
        assertEquals("current", selection.take(true, 9))
        selection.show("same", 10)
        assertNull(selection.take(true, 9))
        val recreated = ApprovalSelection<String>(submitted = selection.submitted)
        recreated.show("same", 10)
        assertNull(recreated.take(true, 9))
    }

    @Test fun everyOutcomeHasAUserMessage() {
        assertEquals(ApprovalOutcome.entries.size, ApprovalOutcome.entries.map { it.message }.toSet().size)
    }

    @Test fun anAnswerFromTheFirstRouteNeverReachesTheSecond() = runBlocking {
        val tried = mutableListOf<String>()
        val answer = firstReachableAnswer(listOf("lan", "tailscale")) { tried += it; "applied" }
        assertEquals("applied", answer)
        assertEquals(listOf("lan"), tried)
    }

    @Test fun anUnreachableRouteHandsOverToTheNextOne() = runBlocking {
        val tried = mutableListOf<String>()
        val answer = firstReachableAnswer(listOf("lan", "tailscale")) { tried += it; if (it == "lan") null else "applied" }
        assertEquals("applied", answer)
        assertEquals(listOf("lan", "tailscale"), tried)
    }

    @Test fun aFailureAfterTheRouteWasReachedEndsTheAttemptWithoutTryingAnotherRoute() = runBlocking {
        val tried = mutableListOf<String>()
        val failure = GatewayFailure("unauthenticated", "no")
        for (error in listOf<Throwable>(failure, IOException("reply lost"))) {
            tried.clear()
            val thrown = runCatching { firstReachableAnswer(listOf("lan", "tailscale")) { tried += it; throw error } }.exceptionOrNull()
            assertSame(error, thrown)
            assertEquals(listOf("lan"), tried)
        }
    }

    @Test fun whenNoRouteIsReachableTheAttemptFailsAfterOneTryEach() = runBlocking {
        val tried = mutableListOf<String>()
        val thrown = runCatching { firstReachableAnswer(listOf("lan", "tailscale")) { tried += it; null as String? } }.exceptionOrNull()
        assertTrue(thrown is GatewayFailure)
        assertEquals(listOf("lan", "tailscale"), tried)
    }
}
