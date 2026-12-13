package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog
import io.github.zerodice0.beardr.connection.PaneHost
import org.junit.Assert.*
import org.junit.Test

class TerminalSlotsTest {
    private val first = Pane("local", "t1", "shell", "p1")
    private val second = first.copy(host = "peer")
    private val left = Any()
    private val right = Any()
    private val slots = TerminalSlots(left)

    @Test fun foldedPhoneAndNarrowWindowCannotSplit() {
        assertTrue(canSplit(600, 600))
        assertFalse(canSplit(599, 840))
        assertFalse(canSplit(720, 599))
    }

    @Test fun invalidChoicesNeverAllocateAnotherSurface() {
        assertFalse(slots.split(second) { error("no current pane") })
        slots.active.pane = first
        assertFalse(slots.split(first.copy(label = "renamed")) { error("duplicate") })
        assertFalse(slots.split(second.copy(selectable = false)) { error("offline") })
        assertTrue(slots.split(second) { right })
        assertFalse(slots.split(first.copy(terminal = "t3")) { error("third pane") })
        assertSame(left, slots.active.terminal)
    }

    @Test fun tappingChangesOnlyInputTargetAndFoldingReleasesOnlyTheOtherSurface() {
        slots.active.pane = first
        assertTrue(slots.split(second) { right })
        assertTrue(slots.activate(right))
        assertFalse(slots.activate(right))
        assertFalse(slots.activate(Any()))
        assertEquals(listOf(left, right), slots.visible.map { it.terminal })
        assertEquals(second, slots.active.pane)
        assertSame(left, slots.collapse())
        assertNull(slots.collapse())
        assertSame(right, slots.visible.single().terminal)
        assertFalse(slots.activate(left))
    }

    @Test fun catalogRefreshKeepsSameTerminalIdsOnDifferentMachinesSeparate() {
        slots.active.pane = first
        slots.split(second) { right }
        val changed = second.copy(label = "new title")
        val catalog = PaneCatalog(listOf(first, changed), listOf(
            PaneHost("local", "local", false, "linux"), PaneHost("peer", "connected", false, "macos")))
        slots.refresh(catalog)
        assertEquals(changed.copy(hostStatus = "connected", hostPlatform = "macos"), slots.other?.pane)
        assertEquals(first.copy(hostStatus = "local", hostPlatform = "linux"), slots.active.pane)
        slots.refresh(PaneCatalog(listOf(first, changed)))
        assertFalse(checkNotNull(slots.other?.pane).selectable)
        assertTrue(checkNotNull(slots.active.pane).selectable)
        assertSame(right, slots.collapse())
    }
}
