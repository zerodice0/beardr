package dev.zerodice0.beardr.ui

import android.content.Context
import com.google.firebase.FirebaseApp
import com.google.firebase.crashlytics.FirebaseCrashlytics

internal fun crashBackend(): CrashBackend = FirebaseCrashBackend

private object FirebaseCrashBackend : CrashBackend {
    override fun setEnabled(context: Context, enabled: Boolean) {
        if (!enabled && FirebaseApp.getApps(context).isEmpty()) return
        checkNotNull(FirebaseApp.initializeApp(context))
        FirebaseCrashlytics.getInstance().apply {
            setCrashlyticsCollectionEnabled(enabled)
            if (!enabled) deleteUnsentReports()
        }
    }
}
