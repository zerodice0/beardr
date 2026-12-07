package io.github.zerodice0.beardr.connection

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

internal data class PaneHost(val id: String, val status: String, val stale: Boolean, val platform: String) {
    val selectable get() = !stale && (status == "local" || status == "connected")
}

internal class PaneCatalog(val entries: List<Pane> = emptyList(), val hosts: List<PaneHost>? = null) {
    private val byHost = hosts?.associateBy { it.id }
    val hasRemote get() = hosts?.any { it.id != "local" } == true
    fun allows(host: String) = if (byHost == null) host == "local" else byHost[host]?.selectable == true

    val panes = entries.map { pane ->
        val host = byHost?.get(pane.host)
        pane.copy(selectable = allows(pane.host), hostStatus = host?.status ?: if (hosts == null && pane.host == "local") "local" else "",
            hostPlatform = host?.platform.orEmpty())
    }
    val visiblePanes = panes.filter { if (byHost == null) it.host == "local" else it.host in byHost }

    fun find(pane: Pane): Pane? = panes.firstOrNull { it.host == pane.host && it.terminal == pane.terminal }

    // List changes never detach or pick a different terminal. Keep the last known heading if it disappears.
    fun updateSelection(pane: Pane?): Pane? = pane?.let { find(it) ?: it }
}

/** The timer and all entry points run on the activity's main dispatcher. */
internal class PaneRefresh(
    private val scope: CoroutineScope,
    initial: PaneCatalog,
    private val listPanes: suspend () -> List<Pane>,
    private val listHosts: suspend () -> List<PaneHost>,
    private val update: (PaneCatalog, freshPanes: Boolean) -> Unit,
) : AutoCloseable {
    private var catalog = initial
    private var visible = false
    private var closed = false
    private var interval = 0L
    private var timer: Job? = null
    private var reading: Job? = null

    fun start(refreshNow: Boolean = true) {
        if (closed || visible) return
        visible = true
        schedule()
        if (refreshNow) refresh()
    }

    fun stop() {
        visible = false
        // Like the web client, stop scheduling but let a read already in progress finish.
        schedule()
    }

    fun refresh() {
        if (!visible || closed || reading?.isActive == true) return
        reading = scope.launch(start = CoroutineStart.LAZY) {
            val nextPanes = read(listPanes)
            val nextHosts = read(listHosts)
            catalog = PaneCatalog(nextPanes ?: catalog.entries, nextHosts)
            schedule()
            update(catalog, nextPanes != null)
        }
        reading?.start()
    }

    private fun schedule() {
        val next = if (!visible) 0L else if (catalog.hasRemote) 5_000L else 10_000L
        if (next == interval) return
        timer?.cancel()
        interval = next
        timer = if (next == 0L) null else scope.launch {
            while (true) {
                delay(next)
                refresh()
            }
        }
    }

    private suspend fun <T> read(load: suspend () -> T): T? = try {
        load()
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (_: Exception) {
        null
    }

    override fun close() {
        closed = true
        stop()
        reading?.cancel()
    }
}
