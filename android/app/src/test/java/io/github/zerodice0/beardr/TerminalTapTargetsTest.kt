package io.github.zerodice0.beardr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalTapTargetsTest {
    private val separator = TerminalTextRow(List(20) { TerminalTextCell("─") })
    private val blank = TerminalTextRow(List(20) { TerminalTextCell("") })
    private val grid = TerminalTextGrid(20, listOf(blank, separator, blank, blank, separator, blank),
        caretCol = 1, caretRow = 2)

    private val cursorAtTap = intArrayOf(190, 60, 10, 20, 190, 60)
    private val cursorNearTap = intArrayOf(180, 60, 10, 20, 180, 60)
    private val cursorAboveTap = intArrayOf(40, 40, 10, 20, 40, 40)
    private val hiddenCursor = intArrayOf(-1, -1, -1, -1, 40, 40)

    private inner class Reader {
        var atBottom = true
        var mouseMode = false
        var alternateScreen = false
        var beforeLookup: () -> Unit = {}
        var afterLookup: () -> Unit = {}
        var link: TerminalLinkHit? = null
        var text: TerminalTextGrid? = grid
        var textReads = 0
        val targets = TerminalTapTargets { col, row, pi, cursorHit, result ->
            assertEquals(19, col)
            assertEquals(3, row)
            beforeLookup()
            val target = terminalTapTarget(col, row, pi, cursorHit, atBottom, link, { alternateScreen }) { textReads++; text }
            afterLookup()
            result(target)
        }

        fun tap(positions: IntArray? = null, visible: (Float, Float) -> Boolean = { _, _ -> true }): Pair<TerminalLinkHit?, Boolean> {
            var target: Pair<TerminalLinkHit?, Boolean>? = null
            targets.readTapTarget(191f, 63f, 10, 20, positions, 1f, { mouseMode }, visible) { target = it.link to it.keyboardHit }
            return checkNotNull(target)
        }
    }

    @Test fun cursorCellPaddingIsLimitedToNearbyTaps() {
        val rect = intArrayOf(40, 60, 20, 30)
        fun hit(x: Float, y: Float) = terminalCursorHit(x, y, rect, 2f) { cx, cy -> cx == 50f && cy == 75f }
        assertTrue(hit(50f, 75f))
        assertTrue(hit(69f, 99f))
        assertFalse(hit(71f, 75f))
        assertFalse(hit(50f, 101f))
        assertFalse(hit(140f, 75f))
    }

    @Test fun largeCursorCellsCapPaddingAtEightByFiveDp() {
        val rect = intArrayOf(40, 60, 40, 60)
        fun hit(x: Float, y: Float) = terminalCursorHit(x, y, rect, 2f) { _, _ -> true }
        assertTrue(hit(96f, 90f)) // Right edge + 8dp (16px), less than half the cell width.
        assertFalse(hit(96.25f, 90f))
        assertTrue(hit(60f, 130f)) // Bottom edge + 5dp (10px), less than a third of the cell height.
        assertFalse(hit(60f, 130.25f))
    }

    @Test fun cursorTouchPaddingDoesNotOpenAnInvisibleCursor() {
        val rect = intArrayOf(40, 60, 20, 30)
        assertFalse(terminalCursorHit(69f, 75f, rect, 2f) { _, _ -> false })
        assertFalse(terminalCursorHit(50f, 75f, null, 2f) { _, _ -> true })
        assertFalse(terminalCursorHit(50f, 75f, intArrayOf(-1, -1, -1, -1), 2f) { _, _ -> true })
    }

    @Test fun shellTargetIncludesTheFullCaretRowAndTheVisibleBottomMargin() {
        fun hit(x: Float, y: Float, positions: IntArray? = hiddenCursor) =
            terminalShellKeyboardHit(x, y, positions, 10, 20, 1f) { vx, vy -> vx in 0f..<205f && vy in 0f..<125f }
        assertTrue(hit(1f, 40f))
        assertTrue(hit(200f, 40f))
        assertTrue(hit(200f, 124f))
        assertFalse(hit(200f, 39f))
        assertFalse(hit(200f, 125f))
        assertFalse(hit(205f, 60f))
        assertFalse(hit(200f, 124f, null))
        assertFalse(hit(200f, 124f, IntArray(6) { -1 }))
    }

    @Test fun shellNearCursorPaddingWorksAboveDrawnAndHiddenCarets() {
        for (positions in listOf(hiddenCursor, intArrayOf(40, 40, 10, 20, 40, 40))) {
            fun hit(x: Float, y: Float, covered: Boolean = false) =
                terminalShellKeyboardHit(x, y, positions, 10, 20, 1f) { vx, vy -> !covered || vx != 45f || vy != 50f }
            assertTrue(hit(45f, 35f))
            assertFalse(hit(45f, 34f))
            assertFalse(hit(45f, 35f, covered = true))
        }
    }

    @Test fun sameTapFollowsPaneProfileChangesAndChecksTheCaretPoint() {
        val reader = Reader()
        assertTrue(reader.tap(hiddenCursor).second)
        assertEquals(0, reader.textReads)
        reader.targets.paneAgent = "pi"
        assertTrue(reader.tap(hiddenCursor) { x, y -> x == 191f && y == 50f }.second)
        assertFalse(reader.tap(hiddenCursor) { _, _ -> false }.second)
        reader.targets.paneAgent = "codex"
        assertTrue(reader.tap(hiddenCursor).second)
        assertEquals(2, reader.textReads)
    }

    @Test fun scrollbackBlocksBothProfilesButPreservesLinks() {
        val reader = Reader()
        for (agent in listOf(null, "pi")) {
            reader.targets.paneAgent = agent
            reader.atBottom = false
            assertFalse(reader.tap(cursorAtTap).second)
            reader.atBottom = true
            assertTrue(reader.tap(cursorAtTap).second)
        }
        reader.targets.paneAgent = null
        reader.link = TerminalLinkHit.Open(TerminalLink("https://example.test/", "osc"))
        assertEquals(reader.link to false, reader.tap(hiddenCursor))
        reader.atBottom = false
        assertEquals(reader.link to false, reader.tap(hiddenCursor))
        assertEquals(1, reader.textReads)
    }

    @Test fun visibleCursorIsUsedOnlyWhenThereIsNoPiEditorAtTheBottom() {
        val reader = Reader()
        reader.targets.paneAgent = "pi"
        reader.text = grid.copy(rows = List(6) { blank })
        assertTrue(reader.tap(cursorAtTap) { x, y -> x == 195f && y == 70f }.second)
        assertFalse(reader.tap(hiddenCursor).second)
        reader.atBottom = false
        assertFalse(reader.tap(cursorAtTap).second)
    }

    @Test fun largerShellAreaIsOnlyAvailableOnThePrimaryScreen() {
        val reader = Reader()
        assertTrue(reader.tap(cursorAboveTap).second)
        assertTrue(reader.tap(hiddenCursor).second)
        reader.alternateScreen = true
        assertFalse(reader.tap(cursorAboveTap).second)
        assertFalse(reader.tap(hiddenCursor).second)
        // The original cursor hit checks the cursor center, not the tap position.
        assertTrue(reader.tap(cursorNearTap) { x, y -> x == 185f && y == 70f }.second)
        reader.alternateScreen = false
        assertTrue(reader.tap(cursorAboveTap).second)
    }

    @Test fun alternateScreenEnteredBeforeRendererLookupStillAllowsNearCursorTapsOnly() {
        val reader = Reader()
        reader.beforeLookup = { reader.alternateScreen = true }
        assertTrue(reader.tap(cursorNearTap).second)
        reader.alternateScreen = false
        assertFalse(reader.tap(cursorAboveTap).second)
    }

    @Test fun clientMouseModePreservesCursorPaddingButDisablesTheLargerShellArea() {
        val reader = Reader()
        assertTrue(reader.tap(cursorAboveTap).second)
        reader.mouseMode = true
        assertTrue(reader.tap(cursorNearTap) { x, y -> x == 185f && y == 70f }.second)
        assertFalse(reader.tap(cursorNearTap) { _, _ -> false }.second)
        assertFalse(reader.tap(cursorAboveTap).second)
    }

    @Test fun clientMouseModeEnabledDuringLookupStillAllowsNearCursorTapsOnly() {
        val reader = Reader()
        reader.afterLookup = { reader.mouseMode = true }
        assertTrue(reader.tap(cursorNearTap).second)
        reader.mouseMode = false
        assertFalse(reader.tap(cursorAboveTap).second)
    }

    @Test fun clientMouseModeDoesNotChangeLinkPrecedenceOrPiEditorTargets() {
        val reader = Reader()
        reader.mouseMode = true
        reader.link = TerminalLinkHit.Blocked
        assertEquals(TerminalLinkHit.Blocked to false, reader.tap(cursorNearTap))
        reader.link = null
        reader.alternateScreen = true
        reader.targets.paneAgent = "pi"
        assertTrue(reader.tap(hiddenCursor).second)
    }
}
