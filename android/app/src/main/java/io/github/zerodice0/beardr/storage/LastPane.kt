package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane

internal data class LastPane(val gatewayId: String, val hostId: String, val paneId: String, val exact: Boolean = false) {
    fun gateway(hosts: List<HostIdentity>) = hosts.firstOrNull { CredentialCipher.id(it) == gatewayId }

    fun find(panes: List<Pane>): Pane? = panes.firstOrNull { it.selectable && it.host == hostId && it.id == paneId }

    fun select(panes: List<Pane>): Pane? = find(panes) ?: panes.firstOrNull { !exact && it.selectable }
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
