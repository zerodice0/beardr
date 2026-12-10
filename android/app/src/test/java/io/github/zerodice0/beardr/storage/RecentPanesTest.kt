package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.RECENT_PANE_CLOCK_SKEW_MS
import io.github.zerodice0.beardr.connection.RECENT_PANE_TTL_MS
import io.github.zerodice0.beardr.connection.RecentPanes
import io.github.zerodice0.beardr.connection.recentId
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RecentPanesTest {
    private val now = 1_800_000_000_000L
    private val panes = (0..10).map { Pane("local", "t$it", "Pane $it", "w1:p$it") }

    @Test fun keepsAtMostEightOtherPanesInMostRecentOrder() {
        val history = panes.foldIndexed(RecentPanes()) { index, recent, pane -> recent.viewed(pane.recentId, now + index) }
        assertEquals(panes.subList(2, 10).reversed(), history.visible(panes.last(), panes))
        assertEquals(8, history.visible(null, panes).size)
        val persisted = JSONObject(history.encode()!!)
        assertEquals(panes.last().terminal, persisted.getJSONObject("latest").getString("terminal"))
        val recent = persisted.getJSONArray("recent")
        assertEquals(panes.subList(2, 10).reversed().map { it.terminal },
            (0 until recent.length()).map { recent.getJSONObject(it).getString("terminal") })
    }

    @Test fun revisitingMovesAPaneToTheFrontWithoutDuplicatingIt() {
        val (one, two, three) = panes
        val history = RecentPanes().viewed(one.recentId, now).viewed(two.recentId, now + 1)
            .viewed(three.recentId, now + 2).viewed(two.recentId, now + 3)
        assertEquals(listOf(two, three, one), history.visible(null, panes))
        assertEquals(listOf(three, one), history.visible(two, panes))
    }

    @Test fun resolvesOnlySelectablePanesFromTheCurrentCatalog() {
        val (one, two, three) = panes
        val remote = one.copy(host = "remote")
        val renamed = one.copy(label = "new name")
        val history = RecentPanes().viewed(one.recentId, now).viewed(two.recentId, now)
            .viewed(three.recentId, now).viewed(remote.recentId, now)
        val catalog = listOf(renamed, three.copy(selectable = false), remote)
        assertEquals(listOf(remote, renamed), history.visible(null, catalog))
    }

    @Test fun expiresAtExactlyTwentyFourHoursAndKeepsRefreshedEntries() {
        val (one, two, three) = panes
        val history = RecentPanes().viewed(one.recentId, now).viewed(two.recentId, now + 1)
            .viewed(three.recentId, now + 1).viewed(three.recentId, now + 2)
        val expires = now + RECENT_PANE_TTL_MS
        assertEquals(86_400_000L, RECENT_PANE_TTL_MS)
        assertEquals(expires, history.nextExpiryAt)
        assertEquals(listOf(three, two, one), history.pruned(expires - 1).visible(null, panes))
        assertEquals(listOf(three, two), history.pruned(expires).visible(null, panes))
        assertNull(history.pruned(expires + 2).encode())
    }

    @Test fun discardsFutureTimestampsBeyondClockSkewToleranceAfterRestoringHistory() {
        val (past, current, future) = panes
        val saved = RecentPanes.fromEntries(listOf(
            RecentPanes.Entry(future.recentId, now + RECENT_PANE_CLOCK_SKEW_MS + 1),
            RecentPanes.Entry(current.recentId, now),
            RecentPanes.Entry(past.recentId, now - 1),
        ))
        val restored = decodeRecentPanes(saved.encode()).pruned(now)

        assertEquals(listOf(current, past), restored.visible(null, panes))
        assertEquals(now - 1 + RECENT_PANE_TTL_MS, restored.nextExpiryAt)
        assertEquals(RecentPanes(), restored.pruned(now + RECENT_PANE_TTL_MS))
    }

    @Test fun clampsSlightlyFutureTimestampsToNowAndStillExpiresAfterTwentyFourHours() {
        val (atLimit, secondsAhead) = panes
        val saved = RecentPanes.fromEntries(listOf(
            RecentPanes.Entry(atLimit.recentId, now + RECENT_PANE_CLOCK_SKEW_MS),
            RecentPanes.Entry(secondsAhead.recentId, now + 3_000L),
        ))
        val restored = decodeRecentPanes(saved.encode()).pruned(now)
        val expiry = now + RECENT_PANE_TTL_MS

        assertEquals(listOf(atLimit, secondsAhead), restored.visible(null, panes))
        assertEquals(listOf(now, now), decodeRecentPanes(restored.encode()).entries.map { it.viewedAt })
        assertEquals(expiry, restored.nextExpiryAt)
        assertEquals(restored, restored.pruned(expiry - 1))
        assertEquals(RecentPanes(), restored.pruned(expiry))
    }

    @Test fun serializesAndRestoresIdentifiersOrderAndTimestamps() {
        val special = Pane("remote:\"한글\"/\\", "terminal\n1", "Label", "p1")
        val history = RecentPanes().viewed(panes.first().recentId, now).viewed(special.recentId, now + 1)
        val restored = decodeRecentPanes(history.encode())
        assertEquals(history, restored)
        assertEquals(listOf(special, panes.first()), restored.visible(null, listOf(panes.first(), special)))
        assertEquals(listOf(special), restored.pruned(now + RECENT_PANE_TTL_MS).visible(null, listOf(panes.first(), special)))
        assertEquals(RecentPanes(), decodeRecentPanes("malformed"))
    }

    @Test fun closingRemovesOnlyTheClosedPanes() {
        val (one, two, three) = panes
        val history = RecentPanes().viewed(one.recentId, now).viewed(two.recentId, now).viewed(three.recentId, now)
        val remaining = decodeRecentPanes(history.without(setOf(one.recentId, three.recentId)).encode())
        assertEquals(listOf(two), remaining.visible(null, panes))
    }

    @Test fun gatewayKeysIsolateHistoryAndAreRemovedWithTheGateway() {
        val gatewayA = CredentialCipher.id(HostIdentity.parse("https://gateway.example.test")!!)
        val gatewayB = CredentialCipher.id(HostIdentity.parse("https://gateway.example.test:8443")!!)
        val values = mutableMapOf<String, String>()
        val history = LastPaneHistory(values::get)
        val (one, two) = panes
        val recentA = RecentPanes().viewed(one.recentId, now)
        val recentB = RecentPanes().viewed(two.recentId, now)
        values[history.recentKey(gatewayA)] = recentA.encode()!!
        values[history.recentKey(gatewayB)] = recentB.encode()!!

        val restored = LastPaneHistory(values::get)
        assertEquals(recentA, restored.recent(gatewayA))
        assertEquals(recentB, restored.recent(gatewayB))
        restored.removedKeys(gatewayA).forEach(values::remove)
        assertEquals(RecentPanes(), restored.recent(gatewayA))
        assertEquals(recentB, restored.recent(gatewayB))
    }
}
