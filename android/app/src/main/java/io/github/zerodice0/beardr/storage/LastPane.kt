package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.RecentPanes

internal data class LastPane(val gatewayId: String, val hostId: String, val paneId: String, val exact: Boolean = false) {
    fun gateway(hosts: List<HostIdentity>) = hosts.firstOrNull { CredentialCipher.id(it) == gatewayId }

    fun find(panes: List<Pane>): Pane? = panes.firstOrNull { it.selectable && it.host == hostId && it.id == paneId }

    fun select(panes: List<Pane>): Pane? = find(panes) ?: panes.firstOrNull { !exact && it.selectable }
}

/** Keep the last-viewed keys for app launch and remember each gateway independently. */
internal class LastPaneHistory(private val read: (String) -> String?) {
    fun latest(): LastPane? = read("gateway")?.let { readPane(it, "host", "pane") }

    fun forGateway(id: String): LastPane? =
        latest()?.takeIf { it.gatewayId == id } ?: readPane(id, "host:$id", "pane:$id")

    fun updated(pane: LastPane): Map<String, String> = buildMap {
        // Preserve the pre-upgrade entry before replacing the global keys with a different gateway.
        val previous = latest()
        if (previous != null && previous.gatewayId != pane.gatewayId) {
            put("host:${previous.gatewayId}", previous.hostId)
            put("pane:${previous.gatewayId}", previous.paneId)
        }
        put("gateway", pane.gatewayId)
        put("host", pane.hostId)
        put("pane", pane.paneId)
        put("host:${pane.gatewayId}", pane.hostId)
        put("pane:${pane.gatewayId}", pane.paneId)
    }

    fun recent(id: String): RecentPanes = decodeRecentPanes(read(recentKey(id)))

    fun recentKey(id: String): String = "recent:$id"

    fun removedKeys(id: String): List<String> = buildList {
        add("host:$id")
        add("pane:$id")
        add(recentKey(id))
        if (read("gateway") == id) addAll(listOf("gateway", "host", "pane"))
    }

    private fun readPane(id: String, hostKey: String, paneKey: String): LastPane? {
        val host = read(hostKey) ?: return null
        val pane = read(paneKey) ?: return null
        return LastPane(id, host, pane)
    }
}

/** Wait briefly for an unavailable remembered remote, without blocking the first usable pane. */
internal class DeferredPaneRestore(private val target: LastPane, private val startedAt: Long) {
    private var pending = true

    fun take(panes: List<Pane>, now: Long): Pane? {
        if (now - startedAt >= 30_000L) pending = false
        if (!pending) return null
        return target.find(panes)?.also { pending = false }
    }
}

internal fun launchPaneTarget(notification: LastPane?, remembered: LastPane?): LastPane? =
    notification ?: remembered
