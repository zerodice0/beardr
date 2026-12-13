package io.github.zerodice0.beardr.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class PanePreviewTest {
    @Test fun showsOnlyTheEndOfTheScreen() {
        assertEquals("b\nc", previewLines("a\nb\nc", 2))
        assertEquals("a", previewLines("a", 3))
        assertEquals("", previewLines("", 2).trim())
    }
}
