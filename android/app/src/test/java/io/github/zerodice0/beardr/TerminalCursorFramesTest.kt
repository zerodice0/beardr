package io.github.zerodice0.beardr

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalCursorFramesTest {
    @Test fun onlyCurrentSnapshotPublishesAndIdenticalCoordinatesDoNotNotify() {
        val frames = TerminalCursorFrames()
        frames.rendererCreated(Thread.currentThread())
        val rect = intArrayOf(0, 0, 10, 20, 0, 0)
        assertFalse(frames.publish(1, rect))
        frames.receivedSnapshot(1)
        assertTrue(frames.publish(1, rect))
        assertFalse(frames.publish(1, rect.copyOf()))
        assertArrayEquals(rect, frames.positions(1))
        assertNull(frames.positions(2))
        assertFalse(frames.publish(2, rect))
        frames.receivedSnapshot(2)
        assertTrue(frames.publish(2, rect))
        assertArrayEquals(rect, frames.positions(2))
    }

    @Test fun recreatingEglPreservesSnapshotOnlyOnTheSameGlThread() {
        val frames = TerminalCursorFrames()
        val first = Thread()
        val second = Thread()
        val rect = intArrayOf(0, 0, 10, 20, 0, 0)
        assertFalse(frames.rendererCreated(first))
        frames.receivedSnapshot(4)
        assertTrue(frames.publish(4, rect))
        assertFalse(frames.rendererCreated(first))
        assertTrue(frames.hasSnapshot(4))
        assertArrayEquals(rect, frames.positions(4))
        assertFalse(frames.ownsRenderer(second))
        assertTrue(frames.rendererCreated(second))
        assertTrue(frames.ownsRenderer(second))
        assertFalse(frames.hasSnapshot(4))
        assertFalse(frames.publish(4, rect))
        assertNull(frames.positions(4))
        frames.receivedSnapshot(5)
        assertTrue(frames.publish(5, rect))
    }

    @Test fun pinchProjectsBothPositionsAroundTheSamePivot() {
        val rect = intArrayOf(40, 80, 20, 40, 40, 80)
        projectTerminalCursor(rect, 1.5f, 20f, 40f, false)
        assertArrayEquals(intArrayOf(50, 100, 30, 60, 50, 100), rect)
        projectTerminalCursor(rect, 1f, 20f, 40f, true)
        assertArrayEquals(intArrayOf(50, 100, 30, 60, -1, -1), rect)
    }
}
