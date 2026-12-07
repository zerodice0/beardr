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

    @Test fun notificationTargetTakesPrecedence() {
        val notification = target.copy(paneId = first.id, exact = true)
        assertEquals(notification, launchPaneTarget(notification, target))
        assertEquals(target, launchPaneTarget(null, target))
        assertEquals(first, notification.select(listOf(exact, first)))
        assertNull(notification.select(listOf(exact)))
    }
}
