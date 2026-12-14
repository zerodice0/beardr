package io.github.zerodice0.beardr.connection

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

internal data class PaneHost(val id: String, val status: String, val stale: Boolean, val platform: String,
    val updatedAtSeconds: Long? = null) {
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

    // Routine list changes never detach or pick a different terminal.
    fun updateSelection(pane: Pane?): Pane? = pane?.let { find(it) ?: it }

    fun afterClose(pane: Pane): Pane? {
        val choices = visiblePanes.filter { it.selectable && (it.host != pane.host || it.terminal != pane.terminal) }
        return choices.firstOrNull { it.host == pane.host && pane.tabId.isNotBlank() && it.tabId == pane.tabId }
            ?: choices.firstOrNull { it.host == pane.host && it.workspaceId.ifEmpty { it.workspace } == pane.workspaceId.ifEmpty { pane.workspace } }
            ?: choices.firstOrNull { it.host == pane.host }
            ?: choices.firstOrNull()
    }

    fun openAfterClose(closed: Pane, open: (pane: Pane, focus: Boolean) -> Unit): Boolean {
        val replacement = afterClose(closed) ?: return false
        // A successful user-initiated close is not a passive list refresh.
        open(replacement, true)
        return true
    }
}

/** The timer and all entry points run on the activity's main dispatcher. */
internal class PaneRefresh(
    private val scope: CoroutineScope,
    initial: PaneCatalog,
    private val listPanes: suspend () -> List<Pane>,
    private val listHosts: suspend () -> List<PaneHost>,
    private val update: (PaneCatalog, freshPanes: Boolean) -> Unit,
    private val listCatalog: suspend (Job?) -> PaneCatalog? = { it?.join(); null },
) : AutoCloseable {
    constructor(scope: CoroutineScope, initial: PaneCatalog, gateway: Gateway, update: (PaneCatalog, Boolean) -> Unit) :
        this(scope, initial, gateway::listPanes, gateway::listHosts, update, gateway::listCatalog)

    // Report actual observations separately from the selectable UI's last-pane fallback.
    var observeCatalog: ((PaneCatalog?, Long, String?) -> Unit)? = null
    private var catalog = initial
    private var visible = false
    private var closed = false
    private var interval = 0L
    private var timer: Job? = null
    private var reading: Job? = null
    private var menuWait: Job? = null

    fun start(refreshNow: Boolean = true) {
        if (closed || visible) return
        visible = true
        schedule()
        if (refreshNow) refresh()
    }

    fun stop() {
        visible = false
        cancelMenuWait()
        // Like the web client, stop scheduling but let a read already in progress finish.
        schedule()
    }

    fun refresh() = refresh(force = false)

    // Only a menu with usable cached rows can yield. The next regular poll (or any
    // explicit refresh) supersedes the wait even if the signer never responds.
    fun refreshMenu(signing: Job?) = refresh(force = false,
        signing = signing?.takeIf { catalog.visiblePanes.any { pane -> pane.selectable } })

    private fun cancelMenuWait() {
        if (menuWait?.isCompleted == false) reading?.cancel()
        menuWait = null
    }

    // A pre-close read may have captured a pane that was just closed. Discard it before reloading.
    fun refreshAfterClose() = refresh(force = true)

    suspend fun reloadAfterCommand(): PaneCatalog? {
        if (closed) return null
        cancelMenuWait()
        reading?.cancel()
        // Keep the poller out until verification finishes, and cancel with this host.
        val fresh = scope.async(start = CoroutineStart.LAZY) { reload(afterCommand = true) }
        reading = fresh
        return fresh.await()
    }

    fun forgetClosed(closed: Set<Pair<String, String>>): PaneCatalog {
        catalog = PaneCatalog(catalog.entries.filterNot { (it.host to it.terminal) in closed }, catalog.hosts)
        return catalog
    }

    private fun refresh(force: Boolean, signing: Job? = null) {
        if (closed || (!force && !visible)) return
        cancelMenuWait()
        if (force) reading?.cancel() else if (reading?.isActive == true) return
        menuWait = signing
        reading = scope.launch(start = CoroutineStart.LAZY) { reload(afterCommand = false, signing) }
        reading?.start()
    }

    private suspend fun reload(afterCommand: Boolean, signing: Job? = null): PaneCatalog? {
        val at = System.currentTimeMillis()
        var fresh = true
        var failureCode: String? = null
        fun failed(error: Exception) { failureCode = (error as? GatewayFailure)?.code }
        val next = read(::failed) {
            listCatalog(signing) ?: run {
                val panes = read(::failed, listPanes)
                fresh = panes != null
                if (afterCommand && !fresh) return@read null
                PaneCatalog(panes ?: catalog.entries, read(::failed, listHosts))
            }
        }
        if (closed) return null
        if (afterCommand && next == null) {
            observeCatalog?.invoke(null, at, failureCode)
            return null
        }
        catalog = next ?: PaneCatalog(catalog.entries, hosts = null)
        schedule()
        update(catalog, next != null && fresh)
        observeCatalog?.invoke(next?.takeIf { fresh && it.hosts != null }, at, failureCode)
        return next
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

    private suspend fun <T> read(failed: (Exception) -> Unit, load: suspend () -> T): T? = try {
        load()
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (error: Exception) {
        failed(error)
        null
    }

    override fun close() {
        closed = true
        stop()
        reading?.cancel()
    }
}
