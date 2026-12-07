package io.github.zerodice0.beardr

import java.io.File
import org.json.JSONArray
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TerminalKeyboardTest {
    @Test fun editorRowsMatchSharedWebCases() {
        val cases = JSONArray(File(checkNotNull(System.getProperty("beardr.piEditorCases"))).readText())
        for (i in 0 until cases.length()) {
            val case = cases.getJSONObject(i)
            val lines = case.getJSONObject("lines")
            val borders = case.optJSONArray("borders")
            val expected = borders?.let { (it.getInt(0) + 1) until it.getInt(1) }
            val actual = piEditorRows(case.getInt("cursor"), case.getInt("cols"), case.getInt("rows")) { row ->
                lines.opt(row.toString()) as? String
            }
            assertEquals(case.getString("name"), expected, actual)
        }
    }

    @Test fun editorHitIncludesAnyColumnInsideButNotBordersOrOutput() {
        val separator = TerminalTextRow(List(20) { TerminalTextCell("─") })
        val blank = TerminalTextRow(List(20) { TerminalTextCell("") })
        // Only the caret coordinates are needed, even with no drawn cursor.
        val grid = TerminalTextGrid(20, listOf(blank, separator, blank, blank, separator, blank),
            caretCol = 1, caretRow = 2)
        assertEquals(true, grid.piEditorHit(19, 3))
        assertEquals(false, grid.piEditorHit(19, 1))
        assertEquals(false, grid.piEditorHit(0, 4))
        assertEquals(false, grid.piEditorHit(0, 5))
        assertEquals(false, grid.piEditorHit(20, 2))
        assertNull(grid.copy(caretCol = -1).piEditorHit(0, 2))
        assertNull(grid.copy(rows = List(6) { blank }).piEditorHit(0, 2))
    }
}
