package io.github.zerodice0.beardr

import android.content.res.Resources
import kotlinx.coroutines.CancellationException

internal object TerminalFonts {
    private val installation = TerminalFontInstallation()
    val isReady get() = installation.isReady

    fun prepareForOpen(resources: Resources) = installation.prepareForOpen { install(resources) }
    fun ensureInstalled(resources: Resources) = installation.ensureInstalled { install(resources) }

    private fun install(resources: Resources) {
        fun font(id: Int) = resources.openRawResource(id).use { it.readBytes() }
        NativeBridge.install(font(R.font.d2coding_regular), font(R.font.d2coding_bold), font(R.font.herdr_symbols))
    }
}

internal class TerminalFontInstallation {
    private val lock = Any()
    @Volatile var isReady = false
        private set

    // Preloading is optional; synchronous construction owns failure reporting.
    fun prepareForOpen(install: () -> Unit) {
        try {
            ensureInstalled(install)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: LinkageError) {
            // The class may remain unusable; construction still reports it as a link error.
        } catch (_: Exception) {
            // Construction can retry a failed resource read or installation.
        }
    }

    fun ensureInstalled(install: () -> Unit) {
        if (isReady) return
        synchronized(lock) {
            if (!isReady) {
                install()
                // The JNI side owns the fonts; the ByteArrays do not escape the install call.
                isReady = true
            }
        }
    }
}
