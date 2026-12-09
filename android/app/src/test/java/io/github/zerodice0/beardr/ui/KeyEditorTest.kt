package io.github.zerodice0.beardr.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class KeyEditorTest {
    @Test fun normalizesSpecialKeysAndModifiers() {
        assertEquals("ctrl+shift+plus", chordFromEditor("", "+", setOf("Shift", "Ctrl")))
        assertEquals("space", chordFromEditor("", " ", emptySet()))
        assertEquals("ctrl+shift+a", chordFromEditor("", "A", setOf("Ctrl")))
        assertEquals("alt+insert", chordFromEditor("Insert", "", setOf("Alt")))
        assertTrue(validChord("ctrl+shift+plus"))
        assertTrue(validChord("space"))
        assertTrue(validChord("f12"))
    }

    @Test fun matchesWebNavigationEncoding() {
        assertEquals("\u001b[H", rawNavigation("home"))
        assertEquals("\u001b[1;5F", rawNavigation("ctrl+end"))
        assertEquals("\u001b[2;4~", rawNavigation("alt+shift+insert"))
        assertEquals("\u001b[6~", rawNavigation("pagedown"))
        assertNull(rawNavigation("shift+tab"))
    }

    @Test fun showsTheDirectionalPadLastButKeepsItsSavedIndexWhenMovingKeys() {
        val esc = KeyCap("Esc", "esc")
        val dpad = KeyCap(DPAD_SYMBOL, DPAD_KEY)
        val tab = KeyCap("Tab", "tab")
        val enter = KeyCap("Enter", "enter")
        val entries = listOf(esc, dpad, tab, enter)
        val order = KeyEditorOrder(entries)

        assertEquals(listOf(0, 2, 3, 1), order.displayIndices)
        assertTrue(order.canMove(0, 1))
        assertTrue(order.canMove(1, -1))
        assertEquals(listOf(tab, dpad, esc, enter), order.move(0, 1))
        assertEquals(listOf(tab, dpad, esc, enter), order.move(1, -1))
        assertFalse(order.canMove(0, -1))
        assertFalse(order.canMove(2, 1))
        assertFalse(order.canMove(3, -1))
        assertEquals(entries, order.move(3, -1))
    }

    @Test fun allowsReorderingWithoutADirectionalPad() {
        val entries = listOf(KeyCap("Esc", "esc"), KeyCap("Tab", "tab"))
        val order = KeyEditorOrder(entries)
        assertEquals(listOf(0, 1), order.displayIndices)
        assertEquals(entries.reversed(), order.move(1, -1))
    }

    @Test fun rejectsClearAndIncompleteChords() {
        assertFalse(validChord(chordFromEditor("Clear (전송 불가)", "", setOf("Ctrl"))))
        assertFalse(validChord(chordFromEditor("", "ab", emptySet())))
        assertFalse(validChord(chordFromEditor("", "한", emptySet())))
        assertFalse(validChord("ctrl+"))
        assertFalse(validChord("ctrl+ctrl+t"))
    }
}
