package io.github.zerodice0.beardr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalImeTest {
    @Test fun drawnCursorKeepsItsPositionEvenWhenLogicalCaretDiffers() {
        assertEquals(PreeditAnchor(40, 80), preeditAnchor(intArrayOf(40, 80, 20, 40, 60, 120), 2, 2, 100, 200))
    }

    @Test fun hiddenCursorUsesLogicalCaretIncludingFirstCell() {
        assertEquals(PreeditAnchor(60, 120), preeditAnchor(intArrayOf(-1, -1, -1, -1, 60, 120), 2, 2, 100, 200))
        assertEquals(PreeditAnchor(0, 0), preeditAnchor(intArrayOf(-1, -1, -1, -1, 0, 0), 2, 2, 100, 200))
    }

    @Test fun missingOffscreenAndStaleCaretStayHidden() {
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, -1, -1), null, 2, 100, 200))
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, -1, -1), 2, 2, 100, 200))
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, 100, 120), 2, 2, 100, 200))
        assertNull(preeditAnchor(intArrayOf(-1, -1, -1, -1, 60, 200), 2, 2, 100, 200))
        assertNull(preeditAnchor(intArrayOf(40, 80, 20, 40, 60, 120), 1, 2, 100, 200))
    }

    @Test fun restartRepairsOnlyMissingOrStaleBindingsForTheReadyFocusedEditor() {
        assertTrue(shouldRestartTerminalIme(ready = true, focused = true, bindingGeneration = null, generation = 2))
        assertTrue(shouldRestartTerminalIme(ready = true, focused = true, bindingGeneration = 1, generation = 2))
        // Once repaired, later opens or readiness notifications keep the live connection and its composition.
        assertFalse(shouldRestartTerminalIme(ready = true, focused = true, bindingGeneration = 2, generation = 2))
        assertFalse(shouldRestartTerminalIme(ready = false, focused = true, bindingGeneration = 1, generation = 2))
        assertFalse(shouldRestartTerminalIme(ready = true, focused = false, bindingGeneration = null, generation = 2))
    }
}
