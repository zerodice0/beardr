package io.github.zerodice0.beardr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalImeTest {
    @Test fun logicalCaretWinsWhenDrawnCursorSpansAWideCell() {
        assertEquals(PreeditAnchor(60, 80), preeditAnchor(intArrayOf(40, 80, 20, 40, 60, 80), 100, 200))
    }

    @Test fun drawnCursorIsTheFallbackWhenLogicalCaretIsUnavailable() {
        assertEquals(PreeditAnchor(40, 80), preeditAnchor(intArrayOf(40, 80, 20, 40, -1, -1), 100, 200))
    }

    @Test fun hiddenCursorUsesLogicalCaretIncludingFirstCell() {
        assertEquals(PreeditAnchor(60, 120), preeditAnchor(intArrayOf(-1, -1, -1, -1, 60, 120), 100, 200))
        assertEquals(PreeditAnchor(0, 0), preeditAnchor(intArrayOf(-1, -1, -1, -1, 0, 0), 100, 200))
    }

    @Test fun missingAndOffscreenCaretStayHidden() {
        assertNull(preeditAnchor(null, 100, 200))
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, -1, -1), 100, 200))
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, 100, 120), 100, 200))
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, 60, 200), 100, 200))
    }

    @Test fun bindingRejectsPriorGenerationEvenWithoutComposition() {
        assertFalse(terminalImeBindingLive(valid = true, current = true, ready = true, bindingGeneration = 1, generation = 2))
        assertFalse(terminalImeBindingLive(valid = false, current = true, ready = true, bindingGeneration = 2, generation = 2))
        assertFalse(terminalImeBindingLive(valid = true, current = false, ready = true, bindingGeneration = 2, generation = 2))
        assertFalse(terminalImeBindingLive(valid = true, current = true, ready = false, bindingGeneration = 2, generation = 2))
        assertTrue(terminalImeBindingLive(valid = true, current = true, ready = true, bindingGeneration = 2, generation = 2))
    }

    @Test fun liveConnectionFromFocusHandoffPreventsRestartAndOpenRequestsCoalesce() {
        val request = TerminalImeRequest()
        val actions = mutableListOf<String>()
        assertTrue(request.schedule(false))
        assertFalse(request.schedule(true))
        assertFalse(request.schedule(true))
        repeat(2) { request.run(true, true, true, { actions += "restart" }, { actions += "open" }) }
        assertEquals(listOf("open"), actions)
    }

    @Test fun restartRequiresReadyFocusedEditorWithMissingOrStaleBinding() {
        val request = TerminalImeRequest()
        val actions = mutableListOf<String>()
        fun run(ready: Boolean, focused: Boolean, live: Boolean) =
            request.run(ready, focused, live, { actions += "restart" }, { actions += "open" })
        request.schedule(true); run(false, true, false)
        request.schedule(true); run(true, false, false)
        request.schedule(true); request.cancel(); run(true, true, false)
        assertTrue(actions.isEmpty())
        request.schedule(false); run(true, true, false)
        request.schedule(false); run(true, true, true)
        assertEquals(listOf("restart"), actions)
        request.schedule(true); run(true, true, false)
        assertEquals(listOf("restart", "restart", "open"), actions)
    }
}
