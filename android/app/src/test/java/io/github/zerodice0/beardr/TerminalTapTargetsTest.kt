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

    private inner class Reader {
        var atBottom = true
        var link: TerminalLinkHit? = null
        var text: TerminalTextGrid? = grid
        var textReads = 0
        val targets = TerminalTapTargets { col, row, pi, cursorHit, result ->
            assertEquals(19, col)
            assertEquals(3, row)
            result(terminalTapTarget(col, row, pi, cursorHit, atBottom, link) { textReads++; text })
        }

        fun tap(cursorHit: Boolean = false, visible: (Float, Float) -> Boolean = { _, _ -> true }): Pair<TerminalLinkHit?, Boolean> {
            var target: Pair<TerminalLinkHit?, Boolean>? = null
            targets.readTapTarget(191f, 63f, 10, 20, cursorHit, visible) { target = it.link to it.keyboardHit }
            return checkNotNull(target)
        }
    }

    @Test fun shellCursorAcceptsNearbyTapsButNotTheRestOfThePromptRow() {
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

    @Test fun sameTapFollowsPaneProfileChangesAndChecksTheCaretPoint() {
        val reader = Reader()
        assertFalse(reader.tap().second)
        assertEquals(0, reader.textReads)
        reader.targets.paneAgent = "pi"
        assertTrue(reader.tap { x, y -> x == 191f && y == 50f }.second)
        assertFalse(reader.tap { _, _ -> false }.second)
        reader.targets.paneAgent = "codex"
        assertFalse(reader.tap().second)
        assertEquals(2, reader.textReads)
    }

    @Test fun scrollbackBlocksBothProfilesButPreservesLinks() {
        val reader = Reader()
        for (agent in listOf(null, "pi")) {
            reader.targets.paneAgent = agent
            reader.atBottom = false
            assertFalse(reader.tap(cursorHit = true).second)
            reader.atBottom = true
            assertTrue(reader.tap(cursorHit = true).second)
        }
        reader.atBottom = false
        reader.link = TerminalLinkHit.Open(TerminalLink("https://example.test/", "osc"))
        assertEquals(reader.link to false, reader.tap(cursorHit = true))
        assertEquals(1, reader.textReads)
    }

    @Test fun visibleCursorIsUsedOnlyWhenThereIsNoPiEditorAtTheBottom() {
        val reader = Reader()
        reader.targets.paneAgent = "pi"
        reader.text = grid.copy(rows = List(6) { blank })
        assertTrue(reader.tap(cursorHit = true) { _, _ -> error("No editor caret to check") }.second)
        reader.atBottom = false
        assertFalse(reader.tap(cursorHit = true).second)
    }
}
