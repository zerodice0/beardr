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
