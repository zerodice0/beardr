package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.TerminalKeyInput
import io.github.zerodice0.beardr.resolveTerminalKey
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import org.junit.Assert.*
import org.junit.Test

class DpadTest {
    @Test fun defaultsReplaceOnlyPiAndShellArrows() {
        val arrows = DpadDirection.entries.map { it.chord }.toSet()
        for (profile in KeyProfile.entries) {
            val keys = defaultKeys(profile)
            if (profile == KeyProfile.PI || profile == KeyProfile.SHELL) {
                assertEquals(listOf(DPAD_SYMBOL), keys.filter { it.isDpad }.map { it.name })
                assertFalse(keys.any { it.value in arrows })
            } else {
                assertFalse(keys.any { it.isDpad })
                assertEquals(arrows, keys.map { it.value }.toSet().intersect(arrows))
            }
        }
    }

    @Test fun keepsSavedIndividualArrowsAndRoundTripsOneDpad() {
        val legacy = """[{"name":"My up","value":"up"},{"name":"Ctrl","value":"ctrl","latch":true}]"""
        val expected = listOf(KeyCap("My up", "up"), KeyCap("Ctrl", "ctrl", latch = true))
        val dpad = KeyCap(DPAD_SYMBOL, DPAD_KEY)
        for (profile in listOf(KeyProfile.PI, KeyProfile.SHELL)) {
            assertEquals(expected, decodeKeyBar(legacy, profile))
            assertEquals(emptyList<KeyCap>(), decodeKeyBar("[]", profile))
            assertEquals(expected + dpad, decodeKeyBar(encodeKeyBar(expected + dpad), profile))
            assertThrows(IllegalArgumentException::class.java) {
                decodeKeyBar(encodeKeyBar(listOf(dpad, dpad)), profile)
            }
        }
        assertEquals(DPAD_KEY, chordFromEditor("십자키", "", setOf("Ctrl")))
        assertFalse(validChord("ctrl+dpad"))
        assertTrue(validChord("ctrl+up"))
    }

    @Test fun cornersHaveDefaultsAndCanBeClearedOrReassigned() {
        assertEquals("esc", loadDpadCorner(DpadCorner.TOP_LEFT, null))
        assertEquals("backspace", loadDpadCorner(DpadCorner.TOP_RIGHT, null))
        assertEquals("tab", loadDpadCorner(DpadCorner.BOTTOM_LEFT, null))
        assertNull(loadDpadCorner(DpadCorner.TOP_LEFT, ""))
        assertEquals("delete", loadDpadCorner(DpadCorner.TOP_LEFT, "delete"))
        assertEquals("clear", loadDpadCorner(DpadCorner.BOTTOM_LEFT, "clear"))
        assertEquals("esc", loadDpadCorner(DpadCorner.TOP_LEFT, "dpad"))
        assertEquals("Backspace", specialKeyLabel("backspace"))
        assertEquals(setOf(0 to 0, 2 to 0, 0 to 2), DpadCorner.entries.map { it.column to it.row }.toSet())
    }

    @Test fun mouseCellClosesPanelAndKeyBarTurnsModeOffWithoutOpeningIt() {
        val opened = DpadMode().tapKeyBar()
        assertTrue(opened.open)
        val mouse = opened.selectMouse()
        assertTrue(mouse.mouse)
        assertFalse(mouse.open)
        val off = mouse.tapKeyBar()
        assertFalse(off.mouse)
        assertFalse(off.open)
        assertTrue(off.tapKeyBar().open)
    }

    @Test fun closingPanelDoesNotChangeMouseMode() {
        assertEquals(DpadMode(), DpadMode(open = true).close())
        assertEquals(DpadMode(mouse = true), DpadMode(open = true, mouse = true).close())
        assertFalse(MouseMode().enabled)
    }

    @Test fun directionUsesRadialDeadZoneAndHorizontalTieBreak() {
        assertNull(dpadDirection(16f, 0f, 16f))
        assertNull(dpadDirection(10f, -10f, 16f))
        assertEquals(DpadDirection.RIGHT, dpadDirection(12f, -12f, 16f))
        assertEquals(DpadDirection.LEFT, dpadDirection(-17f, 4f, 16f))
        assertEquals(DpadDirection.UP, dpadDirection(3f, -17f, 16f))
        assertEquals(DpadDirection.DOWN, dpadDirection(-4f, 17f, 16f))
    }

    @Test fun draggingRepeatsSwitchesDirectionAndStopsAtCenterOrRelease() = runTest {
        val output = mutableListOf<DpadDirection>()
        val feedback = mutableListOf<DpadDirection?>()
        val right = DpadDirection.RIGHT
        val up = DpadDirection.UP
        val left = DpadDirection.LEFT
        val drag = DpadGesture(this, output::add, { fail("A drag must not toggle the overlay") }, feedback::add)
        drag.move(right)
        assertEquals(listOf(right), output)
        delay(399)
        drag.move(right)
        assertEquals(listOf(right), output)
        delay(1); yield()
        assertEquals(listOf(right, right), output)
        delay(50); yield()
        assertEquals(listOf(right, right, right), output)
        drag.move(up)
        assertEquals(listOf(right, right, right, up), output)
        delay(399)
        assertEquals(4, output.size)
        delay(1); yield()
        assertEquals(listOf(right, right, right, up, up), output)
        drag.move(null)
        delay(450)
        assertEquals(5, output.size)
        drag.move(left)
        assertEquals(left, output.last())
        drag.finish(released = true)
        delay(450)
        assertEquals(6, output.size)
        assertEquals(listOf(right, up, null, left, null), feedback)
    }

    @Test fun onlyAnUncancelledTapTogglesAndHoldDoesNotSendOnRelease() = runTest {
        var taps = 0
        val output = mutableListOf<DpadDirection>()
        fun gesture() = DpadGesture(this, output::add, { taps++ })
        gesture().finish(released = false)
        gesture().finish(released = true)
        assertEquals(1, taps)
        val down = DpadDirection.DOWN
        gesture().apply { hold(down); finish(released = true) }
        assertEquals(2, taps)
        val hold = gesture()
        hold.hold(down)
        delay(399)
        assertTrue(output.isEmpty())
        delay(1); yield()
        delay(50); yield()
        hold.finish(released = true)
        assertEquals(listOf(down, down), output)
        assertEquals(2, taps)
    }

    @Test fun heldCellsShareTheKeyBarRepeatPolicy() = runTest {
        assertFalse(keyBarRepeats("clear"))
        for (key in listOf("esc", "tab", "enter", "f1", "shift+tab")) {
            val output = mutableListOf<String>()
            val gesture = DpadGesture(this, output::add, { output += key })
            assertFalse(key, keyBarRepeats(key))
            delay(650)
            assertTrue(output.isEmpty())
            gesture.finish(released = true)
            assertEquals(listOf(key), output)
        }
        listOf("up", "down", "left", "right", "backspace", "delete", "home", "end", "pageup", "pagedown",
            "ctrl+backspace").forEach { assertTrue(it, keyBarRepeats(it)) }
        val output = mutableListOf<String>()
        val backspace = DpadGesture<String>(this, { output += keyBarChord(it, false, setOf("alt")) }, { fail("Repeat must not tap") })
        backspace.hold("backspace")
        delay(450); yield()
        backspace.finish(released = true)
        assertEquals(listOf("alt+backspace", "alt+backspace"), output)
    }

    @Test fun unsupportedCornerTapIsNoticeOnlyAndDoesNotRepeat() = runTest {
        val key = loadDpadCorner(DpadCorner.BOTTOM_LEFT, "clear")!!
        val output = mutableListOf<TerminalKeyInput>()
        val gesture = DpadGesture<String>(this,
            { fail("Clear cannot repeat") }, { output += resolveTerminalKey(key) })
        key.takeIf(::keyBarRepeats)?.let(gesture::hold)
        delay(650)
        assertTrue(output.isEmpty())
        gesture.finish(released = true)
        assertEquals(listOf(TerminalKeyInput.Notice("Clear 키는 herdr 0.9.5에서 보낼 수 없습니다.")), output)
        assertEquals(TerminalKeyInput.Notice("Ctrl+Clear 키는 herdr 0.9.5에서 보낼 수 없습니다."),
            resolveTerminalKey(keyBarChord(key, false, setOf("ctrl"))))
    }

    @Test fun joystickKeepsModifiersOnEachRepeatUntilToggledOff() = runTest {
        val output = mutableListOf<String>()
        var held = setOf("ctrl")
        val drag = DpadGesture<String>(this, { output += keyBarChord(it, false, held) }, { fail("Unexpected tap") })
        drag.move("right")
        delay(450); yield()
        assertEquals(List(3) { "ctrl+right" }, output)
        held = emptySet()
        delay(50); yield()
        assertEquals("right", output.last())
        drag.finish(released = true)
    }

    @Test fun modifiersRemovedFromLayoutCannotRemainLatched() {
        val caps = listOf(KeyCap("Ctrl", "ctrl", latch = true), KeyCap("Alt+Enter", "alt+enter"))
        assertEquals(setOf("ctrl"), retainKeyBarLatches(setOf("ctrl", "alt"), caps))
    }

    @Test fun arrowsUseTheSameModifierChordAsIndividualKeys() {
        val held = setOf("ctrl", "alt", "shift")
        assertEquals("alt+ctrl+shift+up", keyBarChord(DpadDirection.UP.chord, false, held))
        assertEquals("ctrl+left", keyBarChord(DpadDirection.LEFT.chord, false, setOf("ctrl")))
        assertEquals("down", keyBarChord(DpadDirection.DOWN.chord, false, emptySet()))
        assertEquals("ctrl+right", keyBarChord("ctrl+right", false, held))
        assertEquals("app.clear", keyBarChord("app.clear", true, held))
    }
}
