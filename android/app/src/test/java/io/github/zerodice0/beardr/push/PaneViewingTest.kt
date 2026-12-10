package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PaneViewingTest {
    private val pane = Pane("local", "t1", "Pane", "w1:p1")

    @Test fun onlyAConnectedDisplayedTerminalInFrontOfSettingsCountsAsViewed() {
        assertEquals(pane, viewedPane(pane, resumed = true, terminalRoute = true, settingsOpen = false,
            displayed = true, connected = true))
        assertNull(viewedPane(pane, resumed = true, terminalRoute = false, settingsOpen = false,
            displayed = true, connected = true))
        assertNull(viewedPane(pane, resumed = true, terminalRoute = true, settingsOpen = true,
            displayed = true, connected = true))
        assertNull(viewedPane(null, resumed = true, terminalRoute = true, settingsOpen = false,
            displayed = true, connected = true))
    }

    @Test fun pausingClearsTheViewEvenIfTheConnectedSnapshotRemains() {
        fun view(resumed: Boolean) = viewedPane(pane, resumed, terminalRoute = true, settingsOpen = false,
            displayed = true, connected = true)
        assertEquals(pane, view(resumed = true))
        assertNull(view(resumed = false))
        assertEquals(pane, view(resumed = true))
    }

    @Test fun reconnectingNeedsANewDisplayedSnapshot() {
        fun view(displayed: Boolean, connected: Boolean) = viewedPane(pane, resumed = true,
            terminalRoute = true, settingsOpen = false, displayed, connected)
        assertEquals(pane, view(displayed = true, connected = true))
        assertNull(view(displayed = true, connected = false))
        assertNull(view(displayed = false, connected = true))
        assertEquals(pane, view(displayed = true, connected = true))
    }

    @Test fun refreshUsesTheLatestPaneIdOnTheSameMachineForNotificationTags() {
        val updated = pane.copy(id = "w1:p2")
        val remote = updated.copy(host = "remote")
        val otherHost = remote.copy(host = "another")
        fun tags(panes: List<Pane>): PaneNotificationTags {
            val target = PaneCatalog(panes).notificationPane(pane)
            return paneNotificationTags("gateway", target.host, target.id)
        }

        val original = paneNotificationTags("gateway", "local", "w1:p1")
        assertEquals(paneNotificationTags("gateway", "local", "w1:p2"), tags(listOf(remote, updated)))
        assertEquals(original, tags(listOf(remote)))
        assertEquals(original, tags(listOf(remote, otherHost)))
    }
}
