package io.github.zerodice0.beardr

import com.ibm.icu.text.IDNA
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.json.JSONArray
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalLinksTest {
    @Test fun localhostRequiresAnExactHostMatch() {
        for (host in listOf("localhost", "127.0.0.1", "[::1]")) {
            assertEquals(5173, TerminalLinks.localPage("http://$host:5173/path?q#title")?.port)
        }
        assertNull(TerminalLinks.localPage("http://localhost.example:5173"))
        assertNull(TerminalLinks.localPage("http://localhost@pc.example/"))
    }

    private fun row(text: String, width: Int = 48, wrapped: Boolean = false, flags: Int = 0): TerminalLinks.Row =
        TerminalLinks.Row(text.padEnd(width).map { TerminalLinks.Cell(it.toString(), flags = flags) }, wrapped)

    private val idna = IDNA.getUTS46Instance(IDNA.NONTRANSITIONAL_TO_ASCII or IDNA.CHECK_BIDI or IDNA.CHECK_CONTEXTJ)

    private fun explicit(uri: String, label: String) = TerminalLinks.explicit(uri, label) { host ->
        val info = IDNA.Info()
        idna.nameToASCII(host, StringBuilder(), info).toString().takeIf { TerminalLinks.allowsIdnaErrors(info.errors) }
    }

    @Test fun onlyHttpDestinationsOpenAndExplicitLabelsDoNotFallThrough() {
        assertNull(TerminalLinks.explicit("mailto:a@example.test", "https://visible.test"))
        assertNull(TerminalLinks.explicit("javascript:alert(1)", "https://visible.test"))
        assertNull(TerminalLinks.hit(listOf(row("https://visible.test/page", flags = 2)), 0, 0, 4))
        val lines = listOf(row("https://visible.test/page)."))
        assertEquals(TerminalLink("https://visible.test/page", "url:0:0"), TerminalLinks.hit(lines, 0, 0, 4))
        assertNull(TerminalLinks.hit(lines, 0, 0, 25))
        assertNull(TerminalLinks.hit(listOf(row("ftp://files.test/path")), 0, 0, 5))
    }

    @Test fun explicitLinksConfirmOnlyWhenTheLabelDiffersAfterParsing() {
        data class Case(val label: String, val uri: String, val expectedHost: String?)
        val uri = "https://example.test/docs"
        val idn = "https://xn--bcher-kva.test/docs"
        val cases = listOf(
            Case(uri, uri, null),
            Case("  HTTPS://EXAMPLE.TEST/docs  ", uri, null),
            Case("$uri/", uri, null),
            Case("$uri//", uri, "example.test"),
            Case("example.test/docs", uri, null),
            Case("example.test:443/docs", uri, null),
            Case("https://other.test/docs", uri, "example.test"),
            Case("https://example.test/login", uri, "example.test"),
            Case("http://example.test/docs", uri, "example.test"),
            Case("https://example.test/docs?next=yes", uri, "example.test"),
            Case("https://example.test/docs#part", uri, "example.test"),
            Case("Read the docs", uri, "example.test"),
            Case("", uri, "example.test"),
            Case("https://bücher.test/docs", idn, null),
            Case("Read the docs", "https://bücher.test/docs", "xn--bcher-kva.test"),
        )
        for ((label, destination, expected) in cases) {
            val hit = checkNotNull(explicit(destination, label))
            assertEquals(label, expected, hit.confirmationHost)
        }
    }

    @Test fun explicitLinksShareTheWebComparisonCases() {
        val path = checkNotNull(System.getProperty("beardr.linkCompareCases"))
        val cases = JSONArray(File(path).readText())
        assertTrue("The shared comparison suite must include the baseline cases", cases.length() >= 36)
        for (i in 0 until cases.length()) {
            val case = cases.getJSONObject(i)
            val url = case.getString("url")
            val text = case.getString("text")
            val expectedHost = if (case.isNull("host")) null else case.getString("host")
            val context = "case $i: $text → $url"
            val hit = checkNotNull(explicit(url, text)) { context }
            assertEquals(context, case.getBoolean("confirm"), hit.confirmationHost != null)
            assertEquals(context, expectedHost, hit.confirmationHost)
        }
    }

    @Test fun opensTheSameCanonicalDestinationThatTheDialogShows() {
        assertEquals("https://xn--strae-oqa.test/guide", explicit("https://straße.test/guide", "Docs")?.url)
        assertEquals("https://127.0.0.1/guide", explicit("https://0177.0x1/guide", "Docs")?.url)
        assertEquals("https://[::ffff:7f00:1]/guide", explicit("https://[::ffff:127.0.0.1]/guide", "Docs")?.url)
        assertEquals("https://guest@[::ffff:7f00:1]:4433/guide", explicit("https://guest@[::ffff:7f00:1]:4433/guide", "Docs")?.url)
        assertEquals("test.test", explicit("https://test.test", "te\u200Cst.test")?.confirmationHost)
        assertNull(explicit("https://256.1", "Docs"))
    }

    @Test fun explicitLinksAllowIdnaHyphenAndDnsLengthErrorsButRejectOtherErrors() {
        val longLabel = "ä" + "a".repeat(63)
        val longDomainLabel = "ä" + "a".repeat(48)
        val cases = mapOf(
            "-bücher-.test" to "xn---bcher--o2a.test",
            "ab--é.test" to "xn--ab---epa.test",
            "$longLabel.test" to "xn--${"a".repeat(63)}-4hf.test",
            List(5) { longDomainLabel }.joinToString(".") to
                List(5) { "xn--${"a".repeat(48)}-98d" }.joinToString("."),
        )
        for ((idnHost, asciiHost) in cases) {
            val link = checkNotNull(explicit("https://$idnHost/guide", "Read the guide")) { idnHost }
            assertEquals(asciiHost, link.confirmationHost)
            assertEquals("https://$asciiHost/guide", link.url)
        }
        assertNull(explicit("https://-te\u200Dst.test/guide", "Read the guide"))
    }

    @Test fun explicitGridPayloadIncludesLabelAndRunStart() {
        val uri = "https://example.test/docs".toByteArray()
        val label = "문서 열기".toByteArray()
        fun payload(row: Int, uriSize: Int = uri.size) = ByteBuffer.allocate(11 + uri.size + label.size)
            .order(ByteOrder.LITTLE_ENDIAN).put(1).putInt(row).putShort(3).putInt(uriSize).put(uri).put(label).array()
        val first = TerminalLink(String(uri), "osc:7:3", "example.test")
        assertEquals(TerminalLinkHit.Open(first), TerminalLinks.decode(payload(7), 4))
        assertEquals(TerminalLinkHit.Open(first), TerminalLinks.decode(payload(7), 9))
        assertEquals(TerminalLinkHit.Open(first.copy(key = "osc:8:3")), TerminalLinks.decode(payload(8), 4))
        assertEquals(TerminalLinkHit.Blocked, TerminalLinks.decode(payload(7, Int.MAX_VALUE), 4))
    }

    @Test fun blockedOscDoesNotBecomeAnUnlinkedCellEvenOverAnHttpLabel() {
        val uri = "mailto:a@example.test".toByteArray()
        val label = "https://visible.test/docs".toByteArray()
        val payload = ByteBuffer.allocate(11 + uri.size + label.size).order(ByteOrder.LITTLE_ENDIAN)
            .put(1).putInt(7).putShort(3).putInt(uri.size).put(uri).put(label).array()
        assertEquals(TerminalLinkHit.Blocked, TerminalLinks.decode(payload, 4))
        assertEquals(TerminalLinkHit.Blocked, TerminalLinks.decode(byteArrayOf(1), 4))
        assertNull(TerminalLinks.decode(null, 4))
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
