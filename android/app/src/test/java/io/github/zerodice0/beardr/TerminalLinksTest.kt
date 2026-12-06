package io.github.zerodice0.beardr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TerminalLinksTest {
    private fun row(text: String, width: Int = 48, wrapped: Boolean = false, flags: Int = 0): TerminalLinks.Row =
        TerminalLinks.Row(text.padEnd(width).map { TerminalLinks.Cell(it.toString(), flags = flags) }, wrapped)

    @Test fun onlyHttpDestinationsOpenAndExplicitLabelsDoNotFallThrough() {
        assertNull(TerminalLinks.explicit("mailto:a@example.test"))
        assertNull(TerminalLinks.explicit("javascript:alert(1)"))
        assertNull(TerminalLinks.hit(listOf(row("https://visible.test/page", flags = 2)), 0, 0, 4))
        val encoded = byteArrayOf(1) + "https://hidden.test/target".toByteArray()
        assertEquals("https://hidden.test/target", TerminalLinks.decode(encoded, 4)?.url)
        val lines = listOf(row("https://visible.test/page)."))
        assertEquals("https://visible.test/page", TerminalLinks.hit(lines, 0, 0, 4)?.url)
        assertNull(TerminalLinks.hit(lines, 0, 0, 25))
        assertNull(TerminalLinks.hit(listOf(row("ftp://files.test/path")), 0, 0, 5))
    }

    @Test fun softWrapJoinsRealRowsAndBothHalvesHaveTheSameTapIdentity() {
        val first = "https://example.test/a"
        val lines = listOf(row(first, first.length), row("bc/complete", first.length, wrapped = true))
        val start = TerminalLinks.hit(lines, 10, 0, 4)
        assertEquals("https://example.test/abc/complete", start?.url)
        assertEquals(start, TerminalLinks.hit(lines, 10, 1, 2))
    }

    @Test fun inferredWrapRequiresEdgeIndentStyleAndContinuationEvidence() {
        val url = "https://example.test/".padEnd(46, 'a')
        fun lines(tail: String, prefix: String = " ", flags: Int = 0) = listOf(row("$prefix$url"), row(tail, flags = flags))
        val joined = "$url/file.ts"
        assertEquals(joined, TerminalLinks.hit(lines(" /file.ts."), 0, 0, 3)?.url)
        assertEquals(joined, TerminalLinks.hit(lines(" /file.ts."), 0, 1, 3)?.url)
        assertNull(TerminalLinks.hit(lines(" /file.ts."), 0, 1, 9))
        assertEquals(url, TerminalLinks.hit(lines(" Next sentence."), 0, 0, 3)?.url)
        assertEquals(url, TerminalLinks.hit(lines(" /directory/path"), 0, 0, 3)?.url)
        assertEquals(url, TerminalLinks.hit(lines(" /file.ts", flags = 4), 0, 0, 3)?.url)
        assertNull(TerminalLinks.hit(lines("  /file.ts"), 0, 1, 3))
        assertEquals("${url}README", TerminalLinks.hit(lines(" README에서"), 0, 1, 4)?.url)
    }

    @Test fun precedingSupplementaryCharacterDoesNotMoveTheCellHit() {
        val line = TerminalLinks.Row(listOf(TerminalLinks.Cell("😀", flags = 1), TerminalLinks.Cell("")) +
            row(" https://example.test/page").cells)
        assertNull(TerminalLinks.hit(listOf(line), 0, 0, 2))
        assertEquals("https://example.test/page", TerminalLinks.hit(listOf(line), 0, 0, 3)?.url)
    }
}
