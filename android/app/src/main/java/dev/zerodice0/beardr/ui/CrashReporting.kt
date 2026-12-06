package dev.zerodice0.beardr.ui

import android.content.Context

interface CrashBackend {
    fun setEnabled(context: Context, enabled: Boolean)
}

class CrashReporting(private val context: Context) {
    private val settings = context.getSharedPreferences("local_settings", Context.MODE_PRIVATE)
    private val backend = crashBackend()

    val available get() = backend != null
    val enabled get() = available && settings.getBoolean("crash_reporting", false)

    fun restore() { if (enabled) backend?.setEnabled(context, true) }

    fun setEnabled(enabled: Boolean): Boolean {
        val sink = backend ?: return false
        if (enabled) {
            if (!settings.edit().putBoolean("crash_reporting", true).commit()) return false
            if (runCatching { sink.setEnabled(context, true) }.isSuccess) return true
            settings.edit().putBoolean("crash_reporting", false).commit()
            return false
        }
        val disabled = runCatching { sink.setEnabled(context, false) }.isSuccess
        val saved = settings.edit().putBoolean("crash_reporting", false).commit()
        return disabled && saved
    }
}
