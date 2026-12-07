package io.github.zerodice0.beardr.ui

import android.content.Context

enum class CrashConsent { OFF, MANAGED, NATIVE }
enum class CrashChange { APPLIED, RESTART_REQUIRED, FAILED }

internal interface CrashBackend {
    fun requiresRestart(consent: CrashConsent): Boolean = false
    fun restore(consent: CrashConsent, purge: Boolean): Boolean
    fun change(consent: CrashConsent, purge: Boolean): CrashChange
}

internal class CrashReporting private constructor(
    private val backend: CrashBackend?,
    private val load: () -> Pair<CrashConsent, Boolean>,
    private val save: (CrashConsent, Boolean) -> Boolean,
) {
    constructor(context: Context) : this(crashBackend(context), context.crashPreferences())

    private constructor(backend: CrashBackend?, prefs: android.content.SharedPreferences) : this(
        backend,
        { (prefs.getString("crash_consent", null)?.let { value -> CrashConsent.entries.find { it.name == value } }
            ?: CrashConsent.OFF) to prefs.getBoolean("crash_purge", false) },
        { consent, purge -> prefs.edit().putString("crash_consent", consent.name).putBoolean("crash_purge", purge).commit() },
    )

    val available get() = backend != null
    val consent get() = if (available) load().first else CrashConsent.OFF

    fun requiresRestart(next: CrashConsent) = backend?.requiresRestart(next) == true

    fun restore() {
        val (consent, purge) = load()
        if (backend?.restore(consent, purge) == true && purge) save(consent, false)
    }

    fun change(next: CrashConsent): CrashChange {
        val sink = backend ?: return CrashChange.FAILED
        val (previous, pendingPurge) = load()
        val purge = pendingPurge || (previous != CrashConsent.OFF &&
            (next == CrashConsent.OFF || previous == CrashConsent.NATIVE && next != CrashConsent.NATIVE))
        if (!save(next, purge)) return CrashChange.FAILED
        val result = runCatching { sink.change(next, purge) }.getOrDefault(CrashChange.FAILED)
        if (result == CrashChange.FAILED) save(CrashConsent.OFF, true)
        return result
    }

    companion object {
        internal fun withBackend(backend: CrashBackend?, load: () -> Pair<CrashConsent, Boolean>,
            save: (CrashConsent, Boolean) -> Boolean) = CrashReporting(backend, load, save)
    }
}

private fun Context.crashPreferences() = getSharedPreferences("local_settings", Context.MODE_PRIVATE)
