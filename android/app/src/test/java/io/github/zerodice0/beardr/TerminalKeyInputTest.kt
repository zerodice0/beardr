package io.github.zerodice0.beardr

import org.junit.Assert.*
import org.junit.Test

class TerminalKeyInputTest {
    @Test fun softInputKeepsLatchesAcrossDirectCharactersAndSendsNamedEdits() {
        val ctrl = setOf("ctrl")
        assertEquals("ctrl+c", softTextChord("c", ctrl, composing = false))
        assertEquals("ctrl+c", softTextChord("c", ctrl, composing = false))
        assertEquals("ctrl+alt+shift+plus", softTextChord("+", setOf("shift", "alt", "ctrl"), false))
        assertEquals("ctrl+space", softTextChord(" ", ctrl, false))
        assertEquals("ctrl+enter", softTextChord("\r\n", ctrl, false))
        assertEquals("ctrl+backspace", softKeyChord("backspace", ctrl, false))
        assertEquals("ctrl+delete", softKeyChord("delete", ctrl, false))
        assertEquals("ctrl+🙂", softTextChord("🙂", ctrl, false))
        assertNull(softTextChord("c", emptySet(), false))
    }

    @Test fun compositionCommitsAndMultiCharacterEditsStayLiteral() {
        val ctrl = setOf("ctrl")
        for (value in listOf("ㅎ", "한", "c", "\n")) assertNull(softTextChord(value, ctrl, composing = true))
        assertNull(softKeyChord("backspace", ctrl, composing = true))
        assertNull(softTextChord("한글", ctrl, composing = false))
        assertNull(softTextChord("paste", ctrl, composing = false))
        assertNull(softTextChord("\u200D", ctrl, composing = false))
        assertEquals("ctrl+c", softTextChord("c", ctrl, composing = false))
    }

    @Test fun hardwareCombinesLatchedAndPhysicalModifiersWithoutStealingTextOrClipboardShortcuts() {
        val ctrl = setOf("ctrl")
        assertEquals("ctrl+c", physicalInputChord(null, "c", "c", ctrl, ctrl, null, false))
        assertEquals("ctrl+alt+shift+c",
            physicalInputChord(null, "C", "c", ctrl, setOf("alt", "shift"), null, false))
        assertEquals("ctrl+d", physicalInputChord(null, "d", "h", ctrl, emptySet(), null, false))
        assertEquals("ctrl+c", physicalInputChord(null, "ㅊ", "c", ctrl, emptySet(), null, false))
        assertEquals("ctrl+v", physicalInputChord(null, "v", "v", ctrl, ctrl, null, false))
        assertEquals("shift+tab", physicalInputChord("tab", null, null, setOf("shift"), emptySet(), null, false))
        assertEquals(TerminalKeyInput.Text("\u001B[1;5H"), resolveTerminalKey("ctrl+home"))
        assertTrue(physicalClipboardKey("v", emptySet(), ctrl))
        assertTrue(physicalClipboardKey("c", emptySet(), setOf("super")))
        assertNull(physicalInputChord(null, "v", "v", emptySet(), ctrl, null, false))
        assertNull(physicalInputChord(null, "C", "c", emptySet(), setOf("shift"), null, false))
        assertNull(physicalInputChord(null, "c", "c", ctrl, emptySet(), "한", false))
        assertNull(physicalInputChord(null, "€", "e", ctrl, setOf("alt"), null, true))
    }

    @Test fun anEmptyComposingRegionDoesNotSuppressHardwareLatches() {
        val ctrl = setOf("ctrl")
        // An IME can leave a zero-length composing region after deleting the last jamo.
        assertEquals("ctrl+backspace", physicalInputChord("backspace", null, null, ctrl, emptySet(), "", false))
        assertEquals("ctrl+c", physicalInputChord(null, "c", "c", ctrl, emptySet(), "", false))
        assertNull(physicalInputChord("backspace", null, null, ctrl, emptySet(), "ㅎ", false))
    }
}
