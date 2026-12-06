package io.github.zerodice0.beardr.ui

import android.content.Context
import com.google.firebase.FirebaseApp
import com.google.firebase.components.Component
import com.google.firebase.components.ComponentRegistrar
import com.google.firebase.crashlytics.FirebaseCrashlytics
import com.google.firebase.crashlytics.ndk.CrashlyticsNdkRegistrar

internal fun crashBackend(context: Context): CrashBackend = FirebaseCrashBackend(context.applicationContext)

// Firebase discovers this instead of the SDK's eager NDK registrar. Once the component
// graph is initialized, changing its native mode requires a new process.
class ConsentedNdkRegistrar : ComponentRegistrar {
    override fun getComponents(): List<Component<*>> =
        if (nativeConsent) CrashlyticsNdkRegistrar().components else emptyList()

    companion object { @Volatile internal var nativeConsent = false }
}

private class FirebaseCrashBackend(private val context: Context) : CrashBackend {
    override fun restore(consent: CrashConsent, purge: Boolean): Boolean {
        if (started && purge) return false
        if (purge) {
            // Pinned SDK file-store roots. Remove open native sessions as well as queued
            // reports before SDK initialization, so managed-only consent cannot upload them.
            context.filesDir.listFiles().orEmpty().filter {
                it.name in setOf(".crashlytics.v3", ".com.google.firebase.crashlytics",
                    ".com.google.firebase.crashlytics-ndk", ".com.google.firebase.crashlytics.files.v1") ||
                    it.name.startsWith(".com.google.firebase.crashlytics.files.v2:")
            }.forEach { check(it.deleteRecursively()) }
        }
        if (consent != CrashConsent.OFF) enable(consent)
        return true
    }

    override fun change(consent: CrashConsent, purge: Boolean): CrashChange {
        if (started && (purge || (consent == CrashConsent.NATIVE) != ConsentedNdkRegistrar.nativeConsent)) {
            // The SDK's opt-out only takes effect in a new process. The caller must exit
            // after persisting consent; next start purges files before initializing the SDK.
            runCatching { FirebaseCrashlytics.getInstance().setCrashlyticsCollectionEnabled(false) }
            return CrashChange.RESTART_REQUIRED
        }
        if (consent != CrashConsent.OFF) restore(consent, purge)
        return CrashChange.APPLIED
    }

    private fun enable(consent: CrashConsent) {
        if (!started) {
            ConsentedNdkRegistrar.nativeConsent = consent == CrashConsent.NATIVE
            // Disable an SDK preference that may outlive a previously opted-in process.
            context.getSharedPreferences("com.google.firebase.crashlytics", Context.MODE_PRIVATE).edit()
                .remove("firebase_crashlytics_collection_enabled").commit().also { check(it) }
            checkNotNull(FirebaseApp.initializeApp(context))
            started = true
        }
        if ((consent == CrashConsent.NATIVE) == ConsentedNdkRegistrar.nativeConsent) {
            FirebaseCrashlytics.getInstance().setCrashlyticsCollectionEnabled(true)
        }
    }

    companion object { private var started = false }
}
