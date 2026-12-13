package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.storage.CredentialCipher
import java.io.IOException
import org.json.JSONObject

// The path comes from the authenticated device binding, never from a domain suffix.
internal fun authenticatedGatewayId(host: HostIdentity, session: JSONObject, capabilities: Set<String>): String? {
    if ("gateway-id" !in capabilities) return null
    val id = session.opt("gatewayId") as? String
    val path = if (host.fingerprint != null) "lan" else "tailscale"
    if (id == null || !AppSignature.hex(id, 64) || session.opt("gatewayPath") != path) throw routeMismatch()
    return id
}

internal fun routeMismatch() = GatewayFailure("gateway_identity_changed",
    "저장한 게이트웨이와 일치하지 않습니다. 호스트를 확인하고 다시 페어링하세요.")

internal fun retryRoute(stage: Stage, code: String) = stage in setOf(Stage.DNS, Stage.TCP, Stage.TLS) &&
    code in setOf("dns_failed", "tcp_failed", "lan_connection_failed", "lan_tls_failed", "tls_failed")

/**
 * True when a request failed before any answer came back, so another route of the same gateway
 * may be tried. A refusal from the gateway, a changed identity and a LAN key mismatch are not
 * connectivity problems: they end the attempt.
 */
internal fun routeUnreachable(error: Throwable, lan: Boolean): Boolean {
    if (error !is IOException || error is GatewayFailure) return false
    return !(lan && lanTransportFailure(error)?.code == "tls_pin_mismatch")
}

internal class GatewayRoutes(private val hosts: List<HostIdentity>, private val id: (HostIdentity) -> String?) {
    fun group(host: HostIdentity): List<HostIdentity> {
        val gateway = id(host) ?: return listOf(host)
        return (listOf(host) + hosts.filter { id(it) == gateway }).distinct()
            .sortedBy { it.fingerprint == null }
    }

    // Never try another origin of the same kind, or cycle after a failed second attempt.
    fun attempts(host: HostIdentity): List<HostIdentity> {
        val routes = group(host).distinctBy { it.fingerprint == null }
        return if (routes.size == 2) routes else listOf(host)
    }

    fun notificationHost(host: HostIdentity, enabled: Set<String>): HostIdentity {
        val ordered = group(host).sortedBy { it.origin }
        return ordered.firstOrNull { CredentialCipher.id(it) in enabled } ?: ordered.first()
    }
}
