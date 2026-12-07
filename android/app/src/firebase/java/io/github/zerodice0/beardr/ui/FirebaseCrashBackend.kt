package io.github.zerodice0.beardr.ui

import android.content.Context
import com.google.firebase.FirebaseApp
import com.google.firebase.components.Component
import com.google.firebase.components.ComponentRegistrar
import com.google.firebase.crashlytics.FirebaseCrashlytics
import com.google.firebase.crashlytics.CrashlyticsRegistrar
import com.google.firebase.crashlytics.ndk.CrashlyticsNdkRegistrar

internal fun crashBackend(context: Context): CrashBackend = FirebaseCrashBackend(context.applicationContext)

// Firebase discovers this instead of the SDK's eager NDK registrar. Once the component
// graph is initialized, changing its native mode requires a new process.
class ConsentedNdkRegistrar : ComponentRegistrar {
    override fun getComponents(): List<Component<*>> =
        if (FirebaseStartup.mode == CrashConsent.NATIVE) CrashlyticsNdkRegistrar().components else emptyList()
}

class ConsentedCrashRegistrar : ComponentRegistrar {
    override fun getComponents(): List<Component<*>> =
        if (FirebaseStartup.mode == CrashConsent.OFF) emptyList() else CrashlyticsRegistrar().components
}

class ConsentedSessionsRegistrar : ComponentRegistrar {
    override fun getComponents(): List<Component<*>> {
        if (FirebaseStartup.mode == CrashConsent.OFF) return emptyList()
        // Firebase discovers this internal registrar by name. firebase-components also keeps its constructor.
        val original = Class.forName("com.google.firebase.sessions.FirebaseSessionsRegistrar")
            .asSubclass(ComponentRegistrar::class.java).getDeclaredConstructor().newInstance()
        return original.components
    }
}

internal object FirebaseStartup {
    @Volatile var mode = CrashConsent.OFF
        private set
    @Volatile var started = false
        private set

    @Synchronized fun start(context: Context, consent: CrashConsent) {
        if (started) return
        mode = consent
        checkNotNull(FirebaseApp.initializeApp(context))
        started = true
    }
}

private class FirebaseCrashBackend(private val context: Context) : CrashBackend {
    override fun restore(consent: CrashConsent, purge: Boolean): Boolean {
        if (FirebaseStartup.started && FirebaseStartup.mode != CrashConsent.OFF && purge) return false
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

    override fun requiresRestart(consent: CrashConsent) = FirebaseStartup.started && consent != FirebaseStartup.mode

    override fun change(consent: CrashConsent, purge: Boolean): CrashChange {
        if (requiresRestart(consent)) {
            // The SDK's opt-out only takes effect in a new process. The caller must exit
            // after persisting consent; next start purges files before initializing the SDK.
            if (FirebaseStartup.mode != CrashConsent.OFF) {
                runCatching { FirebaseCrashlytics.getInstance().setCrashlyticsCollectionEnabled(false) }
            }
            return CrashChange.RESTART_REQUIRED
        }
        if (consent != CrashConsent.OFF) restore(consent, purge)
        return CrashChange.APPLIED
    }

    private fun enable(consent: CrashConsent) {
        if (!FirebaseStartup.started) {
            // Do not inherit a previous opt-in before restoring the user's current choice.
            context.getSharedPreferences("com.google.firebase.crashlytics", Context.MODE_PRIVATE).edit()
                .remove("firebase_crashlytics_collection_enabled").commit().also { check(it) }
            FirebaseStartup.start(context, consent)
        }
        if (FirebaseStartup.mode == consent) FirebaseCrashlytics.getInstance().setCrashlyticsCollectionEnabled(true)
    }
}
