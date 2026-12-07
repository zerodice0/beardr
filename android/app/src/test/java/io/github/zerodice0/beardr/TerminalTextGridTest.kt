package io.github.zerodice0.beardr

import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalTextGridTest {
    private val wide = TerminalTextCell("한", 2)
    private val accent = TerminalTextCell("e\u0301")
    private val blank = TerminalTextCell("")
    private val space = TerminalTextCell(" ")
    private val grid = TerminalTextGrid(5, listOf(
        TerminalTextRow(listOf(wide, blank, accent, space, blank)),
        TerminalTextRow(listOf(TerminalTextCell("a"), wide, blank, TerminalTextCell("\u00a0"), TerminalTextCell("B")), true),
        TerminalTextRow(listOf(TerminalTextCell("C"), blank, blank, blank, blank)),
    ))

    @Test fun wideTrailingCellAndCombiningMarkBelongToTheWord() {
        assertEquals(0..2, grid.word(1, 0))
        assertEquals(6..7, grid.cell(2, 1))
        assertNull(grid.word(3, 1))
        assertNull(grid.word(-1, 1))
        assertEquals("한e\u0301", grid.selectedText(0..2))
    }

    @Test fun selectionPreservesPrintedSoftWrapSpacesAndHardNewline() {
        assertEquals("한e\u0301 a한\u00a0B\nC", grid.selectedText(0..14))
        assertFalse(grid.matches(grid.copy(rows = grid.rows.reversed()), 0..9))
        assertTrue(grid.matches(grid.copy(rows = grid.rows.dropLast(1) + grid.rows[0]), 0..9))
    }

    @Test fun snapshotPreservesUtf8AndRejectsTruncation() {
        val text = "한".toByteArray()
        val bytes = ByteBuffer.allocate(8 + 1 + 6 + text.size).order(ByteOrder.LITTLE_ENDIAN)
            .putShort(2).putShort(1).putShort(1).putShort(0).put(1).put(2).putShort(text.size.toShort()).put(text)
            .put(1).putShort(0).array()
        assertEquals(TerminalTextGrid(2, listOf(TerminalTextRow(listOf(wide, blank), true)), 1, 0), TerminalTextGrid.parse(bytes))
        assertNull(TerminalTextGrid.parse(bytes.copyOf(bytes.size - 1)))
    }
}
