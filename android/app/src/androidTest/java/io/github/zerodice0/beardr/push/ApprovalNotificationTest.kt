package io.github.zerodice0.beardr.push

import android.os.Build
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ApprovalNotificationTest {
    @Test fun theSameNotificationCanLaunchItsReviewTwice() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val action = approvalReviewAction(context, "not a sealed target")
        val pending = action.actionIntent
        try {
            if (Build.VERSION.SDK_INT >= 31) {
                assertTrue(pending.isImmutable)
                assertTrue(action.isAuthenticationRequired)
            }
            // A dummy target exercises Android's token lifecycle without fetching a real request.
            pending.send()
            pending.send() // An accidental FLAG_ONE_SHOT would throw CanceledException here.
        } finally {
            pending.cancel()
        }
    }

    @Test fun replacementNotificationsGetDistinctReviewActions() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val original = approvalReviewAction(context, "original sealed target").actionIntent
        val replacement = approvalReviewAction(context, "replacement sealed target").actionIntent
        try {
            assertNotEquals(original, replacement)
        } finally {
            original.cancel()
            replacement.cancel()
        }
    }
}
