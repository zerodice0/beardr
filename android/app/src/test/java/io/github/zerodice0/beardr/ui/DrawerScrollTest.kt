package io.github.zerodice0.beardr.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class DrawerScrollTest {
    @Test fun keepsAnEntirelyVisibleRowInPlace() {
        assertEquals(30, paneRevealOffset(30, 200, 100, 50, 50))
        assertEquals(30, paneRevealOffset(30, 200, 100, 0, 50))
    }

    @Test fun movesOnlyFarEnoughToExposeTheRow() {
        assertEquals(110, paneRevealOffset(30, 200, 100, 130, 50))
        assertEquals(10, paneRevealOffset(30, 200, 100, -20, 50))
    }

    @Test fun alignsTheTopIfTheRowCannotFitAndClampsToTheScrollRange() {
        assertEquals(90, paneRevealOffset(30, 200, 100, 60, 120))
        assertEquals(200, paneRevealOffset(150, 200, 100, 130, 50))
        assertEquals(0, paneRevealOffset(10, 200, 100, -20, 50))
    }
}
