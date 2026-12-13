package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.Pane
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** Reads a pane's screen without attaching. Provided only while the gateway offers it and the app is in the foreground. */
internal fun interface PanePreviewReader {
    suspend fun read(pane: Pane): String?
}

internal val LocalPanePreview = staticCompositionLocalOf<PanePreviewReader?> { null }

private const val POLL_MS = 3_000L
private const val GAP_MS = 300L
private const val MAX_BACKOFF_MS = 60_000L
private const val CACHE_SIZE = 64

/** One read at a time across every row, so a long list cannot flood the gateway. */
private val gate = Mutex()
private val cache = object : LinkedHashMap<Pair<String, String>, String>() {
    override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Pair<String, String>, String>?) = size > CACHE_SIZE
}

internal fun previewLines(text: String, lines: Int): String = text.lines().takeLast(lines).joinToString("\n")

/**
 * The last [lines] lines of [pane]'s screen. Reads only while the row is inside the window, never
 * for the pane being viewed, and stops as soon as the row leaves composition or the reader is gone.
 */
@Composable
internal fun PanePreview(pane: Pane, lines: Int, modifier: Modifier = Modifier) {
    val reader = LocalPanePreview.current ?: return
    if (!pane.selectable) return
    val key = pane.host to pane.terminal
    var text by remember(key) { mutableStateOf(cache[key]) }
    var visible by remember(key) { mutableStateOf(false) }
    LaunchedEffect(reader, key, pane.id, visible) {
        if (!visible) return@LaunchedEffect
        var failures = 0
        while (true) {
            val wait = try {
                val next = gate.withLock {
                    reader.read(pane).also { delay(GAP_MS) }
                }
                failures = 0
                if (next == null) { cache.remove(key); text = null } else { cache[key] = next; text = next }
                POLL_MS
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                failures++
                cache.remove(key)
                text = null
                minOf(MAX_BACKOFF_MS, POLL_MS shl minOf(failures, 5))
            }
            delay(wait)
        }
    }
    val shown = text?.let { previewLines(it, lines) }.orEmpty()
    // The text changes on its own, so it is hidden from TalkBack rather than announced.
    Box(modifier.fillMaxWidth().heightIn(min = 1.dp).onGloballyPositioned { visible = !it.boundsInWindow().isEmpty }.clearAndSetSemantics {}) {
        if (shown.isNotEmpty()) {
            Copy(shown, Modifier.padding(top = 2.dp), size = 11, color = Ink.faint, mono = true, lines = lines)
        }
    }
}
