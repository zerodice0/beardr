package io.github.zerodice0.beardr.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class DrawerScrollTest {
    @Test fun alignsAVisibleRowToTheTop() {
        assertEquals(80, paneRevealOffset(30, 200, 50))
        assertEquals(30, paneRevealOffset(30, 200, 0))
    }

    @Test fun alignsRowsOutsideTheViewportToTheTop() {
        assertEquals(160, paneRevealOffset(30, 200, 130))
        assertEquals(10, paneRevealOffset(30, 200, -20))
    }

    @Test fun clampsToTheScrollRange() {
        assertEquals(200, paneRevealOffset(150, 200, 130))
        assertEquals(0, paneRevealOffset(10, 200, -20))
    }
}
