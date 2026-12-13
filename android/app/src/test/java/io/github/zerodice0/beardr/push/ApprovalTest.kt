package io.github.zerodice0.beardr.push

import org.junit.Assert.assertEquals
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

    @Test fun everyOutcomeHasAUserMessage() {
        assertEquals(ApprovalOutcome.entries.size, ApprovalOutcome.entries.map { it.message }.toSet().size)
    }
}
