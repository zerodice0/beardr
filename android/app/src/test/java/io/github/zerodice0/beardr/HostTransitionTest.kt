package io.github.zerodice0.beardr

import io.github.zerodice0.beardr.connection.GatewayRoutes
import io.github.zerodice0.beardr.connection.GatewayFailure
import io.github.zerodice0.beardr.connection.authenticatedGatewayId
import io.github.zerodice0.beardr.connection.retryRoute
import io.github.zerodice0.beardr.diagnostics.Stage
import org.json.JSONObject
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.storage.CredentialCipher
import io.github.zerodice0.beardr.storage.LastPane
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class HostTransitionTest {
    private val current = requireNotNull(HostIdentity.parse("https://studio.example.test"))
    private val other = requireNotNull(HostIdentity.parse("https://lab.example.test"))
    private val first = Pane("local", "terminal-1", "First", "p1")
    private val last = Pane("local", "terminal-2", "Last", "p2")
    private val panes = listOf(first, last)

    @Test fun `recovery targets only a different saved connection`() {
        val saved = listOf(current, other)
        assertEquals(current, recoveryHost(current, other, saved))
        assertNull(recoveryHost(current, current, saved))
        assertNull(recoveryHost(current, other, listOf(other)))
        assertNull(recoveryHost(null, other, saved))
    }

    @Test fun `removing another host preserves terminal settings and can open pairing over them`() {
        assertEquals(HostRemovalDestination.KEEP_SETTINGS,
            hostRemovalDestination(other, current, inSettings = true, pairAgain = false))
        assertEquals(HostRemovalDestination.PAIR_OVER_SETTINGS,
            hostRemovalDestination(other, current, inSettings = true, pairAgain = true))
        assertEquals(HostRemovalDestination.OPEN_HOSTS,
            hostRemovalDestination(other, null, inSettings = true, pairAgain = false))
        assertEquals(HostRemovalDestination.OPEN_HOSTS,
            hostRemovalDestination(other, current, inSettings = false, pairAgain = false))
    }

    @Test fun `removing current host opens the host list or clean pairing including a changed LAN address`() {
        assertEquals(HostRemovalDestination.OPEN_HOSTS,
            hostRemovalDestination(current, current, inSettings = true, pairAgain = false))
        assertEquals(HostRemovalDestination.OPEN_PAIRING,
            hostRemovalDestination(current, current, inSettings = true, pairAgain = true))
        val lan = requireNotNull(HostIdentity.parse("https://192.168.0.2", "1".repeat(64)))
        val moved = requireNotNull(lan.lanAddress("https://192.168.0.3"))
        assertEquals(HostRemovalDestination.OPEN_HOSTS,
            hostRemovalDestination(moved, lan, inSettings = true, pairAgain = false))
        assertNull(recoveryHost(lan, moved, listOf(lan)))
    }

    @Test fun `the old connection closes before a replacement is opened`() {
        val connection = HostConnection<AutoCloseable>()
        var closed = false
        val old = connection.replace { AutoCloseable { closed = true } }
        assertSame(old, connection.current)
        val replacement = connection.replace {
            assertTrue(closed)
            assertNull(connection.current)
            AutoCloseable {}
        }
        assertSame(replacement, connection.current)
        connection.close()
        assertNull(connection.current)
    }

    @Test fun `pairing recovery can reuse the same credential even if the LAN address changed`() {
        val lan = requireNotNull(HostIdentity.parse("https://192.168.0.2", "1".repeat(64)))
        val moved = requireNotNull(lan.lanAddress("https://192.168.0.3"))
        assertEquals(current, savedHostFor(current, listOf(current, other)))
        assertEquals(lan, savedHostFor(lan, listOf(lan)))
        assertEquals(moved, savedHostFor(lan, listOf(moved)))
        assertNull(savedHostFor(lan, listOf(other)))
    }

    @Test fun `switch uses the target host history and falls back when its last pane is gone`() {
        val forOther = LastPane(CredentialCipher.id(other), last.host, last.id)
        assertEquals(last, initialPane(other, forOther, null, panes).restored)
        val wrongHost = initialPane(current, forOther, null, panes)
        assertNull(wrongHost.remembered)
        assertNull(wrongHost.restored)
        assertEquals(first, wrongHost.first)
        val missing = initialPane(other, forOther, null, listOf(first))
        assertNull(missing.restored)
        assertEquals(first, missing.first)
    }

    @Test fun `notification takes precedence only on its gateway`() {
        val remembered = LastPane(CredentialCipher.id(other), last.host, last.id)
        val notification = LastPane(CredentialCipher.id(other), first.host, first.id, exact = true)
        val target = initialPane(other, remembered, notification, panes)
        assertEquals(first, target.notified)
        assertEquals(first, target.restored)
        val wrongGateway = notification.copy(gatewayId = CredentialCipher.id(current))
        assertNull(initialPane(other, remembered, wrongGateway, panes).notified)
        assertEquals(last, initialPane(other, remembered, wrongGateway, panes).restored)
    }

    @Test fun `choosing another pane before refresh discards a missing notification target`() {
        val notification = LastPane(CredentialCipher.id(current), last.host, last.id, exact = true)
        val push = PanePushSelection()
        push.pending = notification
        assertNull(notification.find(listOf(first)))
        push.onExplicitChoice()
        assertNull(push.take(panes))
    }

    @Test fun `refresh applies a pending notification once when no pane was chosen`() {
        val push = PanePushSelection()
        push.pending = LastPane(CredentialCipher.id(current), last.host, last.id, exact = true)
        assertEquals(last, push.take(panes))
        assertNull(push.take(panes))
    }

    @Test fun `a choice during tap lookup blocks that tap but not a later one`() = runTest {
        val notification = LastPane(CredentialCipher.id(other), last.host, last.id, exact = true)
        val push = PanePushSelection()
        assertNull(push.resolveTap {
            push.onExplicitChoice()
            notification
        })
        assertEquals(notification, push.resolveTap { notification })
    }

    @Test fun onlyAuthenticatedMatchingRoutesTryLanThenTailscale() {
        val lan = requireNotNull(HostIdentity.parse("https://192.168.1.10", "a".repeat(64)))
        val proxy = requireNotNull(HostIdentity.parse("https://proxy.example.test"))
        val ids = mapOf(current to "b".repeat(64), lan to "b".repeat(64), other to "c".repeat(64))
        val routes = GatewayRoutes(listOf(current, other, lan, proxy), ids::get)
        assertEquals(listOf(lan, current), routes.attempts(current))
        assertEquals(listOf(lan, current), routes.attempts(lan))
        assertEquals(listOf(other), routes.attempts(other))
        assertEquals(listOf(proxy), routes.attempts(proxy))
        assertEquals(listOf(current), GatewayRoutes(listOf(current, proxy), ids::get).attempts(current))
        val both = setOf(CredentialCipher.id(current), CredentialCipher.id(lan))
        assertEquals(routes.notificationHost(current, both), routes.notificationHost(lan, both))
        assertEquals(current, routes.notificationHost(lan, setOf(CredentialCipher.id(current))))
        assertEquals(proxy, routes.notificationHost(proxy, both))
    }

    @Test fun noRouteFromMissingOrMismatchedCapability() {
        val id = "a".repeat(64)
        val session = JSONObject().put("gatewayId", id).put("gatewayPath", "tailscale")
        val flags = setOf("gateway-id")
        assertNull(authenticatedGatewayId(current, session, emptySet()))
        assertEquals(id, authenticatedGatewayId(current, session, flags))
        for (path in listOf("proxy", "lan", "")) {
            val error = runCatching { authenticatedGatewayId(current, session.put("gatewayPath", path), flags) }.exceptionOrNull()
            assertEquals("gateway_identity_changed", (error as GatewayFailure).code)
        }
    }

    @Test fun onlyPreAuthTransportFailureMaySwitch() {
        assertTrue(retryRoute(Stage.DNS, "dns_failed"))
        assertTrue(retryRoute(Stage.TCP, "lan_connection_failed"))
        assertTrue(retryRoute(Stage.TLS, "lan_tls_failed"))
        assertTrue(!retryRoute(Stage.TLS, "tls_pin_mismatch"))
        assertTrue(!retryRoute(Stage.AUTH, "unauthenticated"))
        assertTrue(!retryRoute(Stage.AUTH, "lan_connection_failed"))
        assertTrue(!retryRoute(Stage.HERDR, "lan_connection_failed"))
    }
}
