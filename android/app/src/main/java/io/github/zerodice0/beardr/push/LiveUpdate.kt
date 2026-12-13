package io.github.zerodice0.beardr.push

import android.app.Notification
import android.os.Bundle
import androidx.annotation.RequiresApi

internal fun supportsLiveUpdates(sdk: Int) = sdk >= 36

// The gateway retains live pane identities for this long to send silent dismissals.
internal const val LIVE_TIMEOUT_MS = 60 * 60 * 1000L

@RequiresApi(36)
internal fun Notification.Builder.liveUpdate(startMs: Long) {
    setStyle(Notification.ProgressStyle().setProgressIndeterminate(true))
    setWhen(startMs.coerceAtMost(System.currentTimeMillis()))
    setUsesChronometer(true)
    setOngoing(true)
    setOnlyAlertOnce(true)
    setTimeoutAfter(LIVE_TIMEOUT_MS)
    // SDK 36.0 lacks the promotion setter. Use the same extra as NotificationCompat.
    addExtras(Bundle().apply { putBoolean("android.requestPromotedOngoing", true) })
}
