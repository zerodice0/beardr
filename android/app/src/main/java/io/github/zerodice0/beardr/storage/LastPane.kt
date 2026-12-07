package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane

internal data class LastPane(val gatewayId: String, val hostId: String, val paneId: String, val exact: Boolean = false) {
    fun gateway(hosts: List<HostIdentity>) = hosts.firstOrNull { CredentialCipher.id(it) == gatewayId }

    fun select(panes: List<Pane>): Pane? =
        panes.firstOrNull { it.selectable && it.host == hostId && it.id == paneId }
            ?: panes.firstOrNull { !exact && it.selectable }
}

internal fun launchPaneTarget(notification: LastPane?, remembered: LastPane?): LastPane? =
    notification ?: remembered
