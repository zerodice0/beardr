package io.github.zerodice0.beardr

import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.storage.CredentialCipher
import io.github.zerodice0.beardr.storage.LastPane

internal fun recoveryHost(current: HostIdentity?, target: HostIdentity, saved: List<HostIdentity>): HostIdentity? =
    current?.takeIf { CredentialCipher.id(it) != CredentialCipher.id(target) && it in saved }

internal enum class HostRemovalDestination { KEEP_SETTINGS, PAIR_OVER_SETTINGS, OPEN_PAIRING, OPEN_HOSTS }

internal fun hostRemovalDestination(removed: HostIdentity, current: HostIdentity?, inSettings: Boolean,
    pairAgain: Boolean): HostRemovalDestination {
    val keep = inSettings && current != null && CredentialCipher.id(current) != CredentialCipher.id(removed)
    return when {
        keep && pairAgain -> HostRemovalDestination.PAIR_OVER_SETTINGS
        keep -> HostRemovalDestination.KEEP_SETTINGS
        pairAgain -> HostRemovalDestination.OPEN_PAIRING
        else -> HostRemovalDestination.OPEN_HOSTS
    }
}

internal data class InitialPane(val remembered: LastPane?, val notified: Pane?, val restored: Pane?, val first: Pane?)

internal fun initialPane(host: HostIdentity, remembered: LastPane?, notification: LastPane?, panes: List<Pane>): InitialPane {
    val id = CredentialCipher.id(host)
    val target = remembered?.takeIf { it.gatewayId == id }
    val pushed = notification?.takeIf { it.gatewayId == id }?.find(panes)
    val restored = pushed ?: target?.find(panes)
    return InitialPane(target, pushed, restored, restored ?: panes.firstOrNull { it.selectable })
}
