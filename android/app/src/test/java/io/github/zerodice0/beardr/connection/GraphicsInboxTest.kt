package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.connection.GraphicsInbox.Offer
import okio.ByteString.Companion.toByteString
import org.junit.Assert.*
import org.junit.Test

class GraphicsInboxTest {
    @Test fun activePacketConsumesCreditAndFramesStayInOrder() {
        val inbox = GraphicsInbox(window = true)
        val frames = (1..5).map { ByteArray(4) { _ -> it.toByte() }.toByteString() }
        assertEquals(Offer.START, inbox.offer(frames[0]))
        assertEquals(frames[0], inbox.next())
        for (frame in frames.subList(1, 4)) assertEquals(Offer.QUEUED, inbox.offer(frame))
        assertEquals(Offer.OVERFLOW, inbox.offer(frames[4]))
        assertTrue(inbox.consumed())
        assertEquals(Offer.QUEUED, inbox.offer(frames[4]))
        for (frame in frames.drop(1)) {
            assertEquals(frame, inbox.next())
            assertTrue(inbox.consumed())
        }
        assertNull(inbox.next())
        assertEquals(Offer.START, inbox.offer(frames[0]))
    }

    @Test fun wireBudgetIncludesTheActivePacket() {
        val inbox = GraphicsInbox(window = true)
        val bytes = ByteArray(17 * 1024 * 1024).toByteString()
        assertEquals(Offer.START, inbox.offer(bytes))
        assertEquals(bytes, inbox.next())
        assertEquals(Offer.OVERFLOW, inbox.offer(bytes))
        assertTrue(inbox.consumed())
        assertEquals(Offer.QUEUED, inbox.offer(bytes))
    }

    @Test fun reconnectDiscardsOldQueueAndLegacyHasOneCredit() {
        val bytes = ByteArray(4).toByteString()
        val old = GraphicsInbox(window = true)
        assertEquals(Offer.START, old.offer(bytes))
        assertEquals(bytes, old.next())
        assertEquals(Offer.QUEUED, old.offer(bytes))
        old.close()
        assertFalse(old.consumed())
        assertNull(old.next())
        assertEquals(Offer.CLOSED, old.offer(bytes))
        val legacy = GraphicsInbox(window = false)
        assertEquals(Offer.START, legacy.offer(bytes))
        assertEquals(Offer.OVERFLOW, legacy.offer(bytes))
    }
}
