package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LastPaneTest {
    private val gateway = HostIdentity.parse("https://one.example.test")!!
    private val target = LastPane(CredentialCipher.id(gateway), "local", "w1:p2")
    private val first = Pane("local", "t1", "First", "w1:p1")
    private val exact = Pane("local", "t2", "Last", "w1:p2")
    private val wrongHost = exact.copy(host = "ssh:another")

    @Test fun restoresOnlyTheExactGatewayHostAndPane() {
        val other = HostIdentity.parse("https://one.example.test:8443")!!
        assertEquals(gateway, target.gateway(listOf(other, gateway)))
        assertNull(target.gateway(listOf(other)))
        assertEquals(exact, target.select(listOf(wrongHost, first, exact)))
    }

    @Test fun missingPaneFallsBackToTheFirstSelectablePaneOnTheGateway() {
        val unselectable = first.copy(selectable = false)
        assertEquals(wrongHost, target.select(listOf(unselectable, wrongHost, first)))
        assertEquals(first, target.select(listOf(first, wrongHost)))
        assertNull(target.select(listOf(unselectable)))
        assertNull(target.select(emptyList()))
    }

    @Test fun skipsAnExactMatchThatCannotBeOpened() {
        assertEquals(first, target.select(listOf(exact.copy(selectable = false), first)))
    }

    @Test fun deferredRestoreWaitsForTheExactRemotePaneAndOnlySelectsItOnce() {
        val remote = target.copy(hostId = wrongHost.host)
        val restore = DeferredPaneRestore(remote, startedAt = 1_000L)
        assertNull(restore.take(listOf(first, wrongHost.copy(selectable = false)), now = 5_000L))
        assertEquals(wrongHost, restore.take(listOf(first, wrongHost), now = 30_999L))
        assertNull(restore.take(listOf(wrongHost), now = 30_999L))
    }

    @Test fun deferredRestoreExpiresAtThirtySeconds() {
        val restore = DeferredPaneRestore(target.copy(hostId = wrongHost.host), startedAt = 1_000L)
        assertNull(restore.take(listOf(wrongHost), now = 31_000L))
    }

    @Test fun historyPreservesTheLegacyPaneWhenFirstVisitingAnotherGateway() {
        val other = LastPane("another-gateway", "remote", "w2:p1")
        val values = mutableMapOf("gateway" to target.gatewayId, "host" to target.hostId, "pane" to target.paneId)
        val history = LastPaneHistory(values::get)
        assertEquals(target, history.latest())
        assertEquals(target, history.forGateway(target.gatewayId))
        assertNull(history.forGateway(other.gatewayId))

        values.putAll(history.updated(other))
        assertEquals(other, history.latest())
        assertEquals(other, history.forGateway(other.gatewayId))
        assertEquals(target, history.forGateway(target.gatewayId))

        val next = target.copy(paneId = first.id)
        values.putAll(history.updated(next))
        assertEquals(next, history.latest())
        assertEquals(next, history.forGateway(target.gatewayId))
        assertEquals(other, history.forGateway(other.gatewayId))
    }

    @Test fun forgettingTheMostRecentGatewayKeepsOtherGatewayHistory() {
        val other = LastPane("another-gateway", "remote", "w2:p1")
        val values = mutableMapOf<String, String>()
        val history = LastPaneHistory(values::get)
        values.putAll(history.updated(other))
        values.putAll(history.updated(target))

        history.removedKeys(target.gatewayId).forEach { values.remove(it) }
        assertNull(history.latest())
        assertNull(history.forGateway(target.gatewayId))
        assertEquals(other, history.forGateway(other.gatewayId))
    }

    @Test fun notificationTargetTakesPrecedence() {
        val notification = target.copy(paneId = first.id, exact = true)
        assertEquals(notification, launchPaneTarget(notification, target))
        assertEquals(target, launchPaneTarget(null, target))
        assertEquals(first, notification.select(listOf(exact, first)))
        assertNull(notification.select(listOf(exact)))
    }
}
