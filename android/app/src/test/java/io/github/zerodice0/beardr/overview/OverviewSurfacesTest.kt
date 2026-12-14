package io.github.zerodice0.beardr.overview

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OverviewSurfacesTest {
    private val active = OverviewCounts(working = 2, blocked = 1, unknown = 0, pendingWorking = false,
        checkedAtMs = 50L, validUntilMs = 100L)

    @Test fun `a recent working signal does not invent a widget working count`() {
        val hinted = active.copy(working = 0, pendingWorking = true)
        assertNull(overviewDisplayedWorking(hinted))
        assertNull(overviewDisplayedWorking(hinted.copy(working = null)))
        assertEquals(2, overviewDisplayedWorking(hinted.copy(working = 2)))
    }

    @Test fun `widget stops treating counts as current at the deadline`() {
        assertFalse(overviewWidgetExpired(active, 99L))
        assertTrue(overviewWidgetExpired(active, 100L))
        assertTrue(overviewWidgetExpired(active, 101L))
    }

    @Test fun `widget labels do not echo addresses or paths`() {
        assertEquals("작업 에이전트", overviewWidgetLabel("  작업\n에이전트  "))
        for (label in listOf("https://example.invalid", "shell@example.invalid", "192.0.2.3", "fd00::12", "machine.local", "/tmp/pane", "key=example")) {
            assertNull(overviewWidgetLabel(label))
        }
    }
}
