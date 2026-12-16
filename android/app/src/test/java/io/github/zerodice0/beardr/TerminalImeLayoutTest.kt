package io.github.zerodice0.beardr

import org.junit.Assert.*
import org.junit.Test

class TerminalImeLayoutTest {
    @Test fun prepareStartProgressAndEndTrackOnlyTheCurrentAnimation() {
        val state = TerminalImeAnimation<Any>()
        val ime = Any()
        val other = Any()
        state.prepare(ime, 0)
        assertSame(ime, state.pending)
        assertEquals(TerminalImeInsets(0), state.insets)

        state.start(other)
        state.progress(listOf(other), 100)
        state.end(other)
        assertEquals(TerminalImeInsets(0), state.insets)

        state.start(ime)
        assertNull(state.pending)
        assertEquals(TerminalImeInsets(0, targetReady = true), state.insets)
        state.cancelPending(ime) // Deferred API 30 cleanup must leave a started animation alone.
        state.progress(listOf(other, ime), 120)
        assertEquals(TerminalImeInsets(120, targetReady = true), state.insets)
        state.progress(listOf(other), 200)
        assertEquals(TerminalImeInsets(120, targetReady = true), state.insets)

        state.end(ime)
        assertEquals(TerminalImeInsets(), state.insets)
        assertNull(state.pending)
    }

    @Test fun api30CanCancelAPrepareWithoutStartOrEnd() {
        val state = TerminalImeAnimation<Any>()
        val ime = Any()
        state.prepare(ime, 240)
        state.cancelPending(checkNotNull(state.pending))
        assertEquals(TerminalImeInsets(), state.insets)
        assertNull(state.pending)
        state.start(ime)
        state.progress(listOf(ime), 0)
        assertEquals(TerminalImeInsets(), state.insets)
    }

    @Test fun aReversalPreservesVisibleProgressAndIgnoresStaleCallbacks() {
        val state = TerminalImeAnimation<Any>()
        val opening = Any()
        val closing = Any()
        state.prepare(opening, 0)
        val staleCleanup = checkNotNull(state.pending)
        state.start(opening)
        state.progress(listOf(opening), 120)
        state.prepare(closing, 240)
        state.cancelPending(staleCleanup)
        state.end(opening)
        assertSame(closing, state.pending)
        assertEquals(TerminalImeInsets(120), state.insets)
        state.start(closing)
        state.progress(listOf(closing), 80)
        assertEquals(TerminalImeInsets(80, targetReady = true), state.insets)
        state.end(closing)
        assertEquals(TerminalImeInsets(), state.insets)
    }

    @Test fun backingHeightStaysFixedWhileGridUsesTheTargetAtEveryFrame() {
        for (visibleInset in listOf(0, 120, 240)) {
            val visibleHeight = 600 - visibleInset
            assertEquals(TerminalViewport(320, 600, 360, true),
                TerminalImeViewport(visibleInset, 240, true).measure(320, visibleHeight))
            assertEquals(TerminalViewport(320, 600, 600, true),
                TerminalImeViewport(visibleInset, 0, true).measure(320, visibleHeight))
        }
        assertEquals(TerminalViewport(320, 600, 480, false), TerminalImeViewport(120, 120).measure(320, 480))
        assertEquals(TerminalViewport(320, 480, 480, false), TerminalImeViewport().measure(320, 480))
        assertEquals(1, TerminalImeViewport(0, 200, true).measure(320, 120).gridHeight)
    }

    @Test fun ompKeepsItsGridAndFollowsTheEditorAcrossImeReversals() {
        val full = 45 * 31
        val inset = 17 * 31
        var pan = 0
        for (visible in listOf(0, 200, inset, 100, inset, 0)) {
            val height = full - visible
            val ime = TerminalImeViewport(visible, if (visible == inset) 0 else inset, true)
            val viewport = ime.measure(93 * 13, height, "omp")
            assertEquals(full, viewport.gridHeight)
            pan = terminalImePan(height, viewport.gridHeight, 31, 42 * 31, pan)
            assertEquals(visible, pan)
            assertEquals(0, terminalImePan(height, full, 31, 10 * 31, pan))
        }
        val opened = TerminalImeViewport(inset, inset)
        assertEquals(full, opened.measure(1209, full - inset, "omp").gridHeight)
        for (agent in listOf(null, "pi", "codex")) {
            assertEquals(full - inset, opened.measure(1209, full - inset, agent).gridHeight)
        }
    }

    @Test fun historyKeepsItsPanUntilTheKeyboardClosesAndTinyWindowsKeepTheCaret() {
        assertEquals(0, terminalImePan(868, 1395, 31, -1, 0))
        assertEquals(527, terminalImePan(868, 1395, 31, -1, 527))
        assertEquals(100, terminalImePan(1295, 1395, 31, -1, 527))
        assertEquals(0, terminalImePan(1395, 1395, 31, -1, 100))
        assertEquals(62, terminalImePan(31, 1395, 31, 62, 0))
    }

    @Test fun drawSizeWaitsForMatchingBufferAndIgnoresEarlyFlagChanges() {
        val opened = TerminalViewport(320, 600, 360, true)
        assertNull(nextTerminalDrawSize(null, opened, 720, 600, 18f))
        assertNull(nextTerminalDrawSize(null, opened, 320, 360, 18f))
        val drawn = TerminalDrawSize(320, 600, 360, 18f)
        assertEquals(drawn, nextTerminalDrawSize(null, opened, 320, 600, 18f))
        assertNull(nextTerminalDrawSize(drawn, opened.copy(early = false), 320, 600, 18f))
        assertEquals(drawn.copy(fontPixels = 20f), nextTerminalDrawSize(drawn, opened, 320, 600, 20f))
        assertEquals(drawn.copy(gridHeight = 600), nextTerminalDrawSize(drawn, null, 320, 600, 18f))
    }

    @Test fun onlyAnEarlyShrinkWithUnchangedBufferAndFontRetainsLowerRows() {
        val closed = TerminalDrawSize(320, 600, 600, 18f)
        val opened = closed.copy(gridHeight = 360)
        assertTrue(opened.retainLowerRows(closed, early = true))
        assertFalse(opened.retainLowerRows(closed, early = false))
        assertFalse(opened.retainLowerRows(null, early = true))
        assertFalse(closed.retainLowerRows(opened, early = true))
        assertFalse(closed.retainLowerRows(closed, early = true))
        assertFalse(opened.copy(width = 360).retainLowerRows(closed, early = true))
        assertFalse(opened.copy(height = 640).retainLowerRows(closed, early = true))
        assertFalse(opened.copy(fontPixels = 20f).retainLowerRows(closed, early = true))
    }
}
