package io.github.zerodice0.beardr.push

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NotificationTagsTest {
    @Test fun paneAndSummaryCancellationUseTheTagsThatWerePosted() {
        val tags = paneNotificationTags("gateway", "remote-1", "w1:p2")
        assertEquals("gateway:gUaCchAqm_k9dnmDvAz-zhjBg3xx1kU3IjEK95S6a8s", tags.pane)
        assertEquals("gateway:Z5jhBozJrJ9FQ3Fg2fPFjKUFCbrluyb9IwC1l2-ZOPU", tags.summary)
        assertEquals(notificationTag("gateway", "remote-1/w1:p2"), tags.pane)
        assertEquals(notificationTag("gateway", "beardr-summary"), tags.summary)
    }

    @Test fun hashesUtf8AndKeepsTheGatewayIdPrefix() {
        assertEquals("gateway:GzBAz99WzdTNCi_itp4gQ9PIw2YphFR_8O6OoB-8rVQ", notificationTag("gateway", "한글/창"))
        assertEquals("other:GzBAz99WzdTNCi_itp4gQ9PIw2YphFR_8O6OoB-8rVQ", notificationTag("other", "한글/창"))
    }

    @Test fun foregroundSuppressionOnlyMatchesTheViewedPaneOnThisGateway() {
        val tags = paneNotificationTags("gateway", "remote-1", "w1:p2")
        assertTrue(tags.suppresses(notificationTag("gateway", "remote-1/w1:p2")))
        assertFalse(tags.suppresses(notificationTag("gateway", "remote-1/w1:p3")))
        assertFalse(tags.suppresses(notificationTag("gateway", "remote-2/w1:p2")))
        assertFalse(tags.suppresses(notificationTag("other", "remote-1/w1:p2")))
        assertFalse(tags.suppresses(notificationTag("other", "beardr-summary")))
        assertFalse(tags.suppresses(tags.summary))
    }
}
