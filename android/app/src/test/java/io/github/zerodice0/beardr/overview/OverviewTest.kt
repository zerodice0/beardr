package io.github.zerodice0.beardr.overview

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog
import io.github.zerodice0.beardr.connection.PaneHost
import org.junit.Assert.*
import org.junit.Test

class OverviewTest {
    private val at = 1_700_000_000_000L
    private val first = OverviewBinding("profile-1", "credential-1", "gateway-1")
    private val alias = OverviewBinding("profile-2", "credential-2", "gateway-1")
    private val other = OverviewBinding("profile-3", "credential-3", "gateway-2")
    private val pane = Pane("local", "terminal", "표시용 이름", "w:p", agent = "pi", agentStatus = "working",
        summary = "private command history", cwdName = "private cwd", fullLabel = "private full title")
    private val local = PaneHost("local", "local", false, "linux")
    private val catalog = PaneCatalog(listOf(pane), listOf(local))

    private fun input(binding: OverviewBinding, catalog: PaneCatalog = this.catalog, at: Long = this.at,
        issue: OverviewIssue? = null) = OverviewInput(binding, binding.profile,
        OverviewStored(binding, true, OverviewSample.project(catalog, at, at * 1000), issue))

    @Test fun aliasesDeduplicateButSameMachineAndPaneOnAnotherGatewayDoNot() {
        val view = overviewView(listOf(input(first), input(alias, at = at + 1), input(other)), emptyList(), at + 2)
        assertEquals(listOf(alias, other), view.rows.map { it.target.binding })
        assertEquals(2, view.counts.working)
        assertEquals(0, view.counts.blocked)
        assertEquals("", view.rows.first().pane.summary)
        assertEquals("", view.rows.first().pane.cwdName)
        assertEquals("", view.rows.first().pane.fullLabel)
    }

    @Test fun failedStaleAndWithdrawnAreNotConfirmedZero() {
        val failed = overviewView(listOf(input(first, issue = OverviewIssue.Failed)), emptyList(), at)
        assertNull(failed.counts.working)
        assertEquals(1, failed.counts.unknown)
        assertEquals(at, failed.counts.checkedAtMs)
        val stale = overviewView(listOf(input(first)), emptyList(), at + OVERVIEW_VALID_MS)
        assertNull(stale.counts.blocked)
        assertEquals(OverviewIssue.Stale, stale.sources.single().issue)
        assertFalse(stale.rows.single().current)
        assertEquals(0, overviewView(listOf(input(first, PaneCatalog(emptyList(), listOf(local)))), emptyList(), at).counts.working)
        val withdrawn = overviewView(emptyList(), emptyList(), at)
        assertNull(withdrawn.counts.working)
        assertTrue(withdrawn.rows.isEmpty())
    }

    @Test fun onlyRecentHintsForMatchingRegistrationAreUnconfirmedAndNeverCounted() {
        val signal = WorkingHint(first, "local", "w:p", at * 1000 + 1000, at + 1)
        val unsupported = OverviewInput(first, first.profile, OverviewStored(first, false, issue = OverviewIssue.Unsupported))
        val view = overviewView(listOf(unsupported), listOf(signal), at + 3 * 60_000)
        assertTrue(view.counts.pendingWorking)
        assertNull(view.counts.working)
        assertEquals(signal.expiresAtMs, view.counts.nextPresentationAtMs)
        for (inputs in listOf(listOf(input(first, at = at + 5)), listOf(input(first.copy(registration = "different"))),
            listOf(input(first, issue = OverviewIssue.Repair)), emptyList())) {
            assertFalse(overviewView(inputs, listOf(signal), at + 6).counts.pendingWorking)
        }
        assertFalse(overviewView(listOf(input(first, issue = OverviewIssue.Failed)), listOf(signal), signal.expiresAtMs)
            .counts.pendingWorking)
        assertFalse(overviewView(listOf(unsupported), emptyList(), at + 1).counts.pendingWorking)
    }

    @Test fun remoteRowsUseTheirOwnObservationAndDeadline() {
        val remote = PaneHost("remote", "connected", false, "linux", at / 1000 - 240)
        val remotePane = pane.copy(host = "remote", agentStatus = "blocked")
        val withRemote = PaneCatalog(listOf(remotePane), listOf(local, remote))
        val valid = overviewView(listOf(input(first, withRemote)), emptyList(), at)
        assertEquals(1, valid.counts.blocked)
        assertEquals(at + 60_000, valid.counts.validUntilMs)
        val old = PaneCatalog(listOf(remotePane), listOf(local, remote.copy(updatedAtSeconds = at / 1000 - 300)))
        val partial = overviewView(listOf(input(first, old)), emptyList(), at)
        assertTrue(partial.rows.isEmpty())
        assertEquals(1, partial.counts.unknown)
        assertEquals(0, partial.counts.blocked)
        val remoteHint = WorkingHint(first, "remote", "w:p", (at - 1_000) * 1000, at)
        assertTrue(overviewView(listOf(input(first, withRemote)), listOf(remoteHint), at).counts.pendingWorking)
    }

    @Test fun recentWorkingSurvivesCountExpiryButNotCancelOrTheOriginalTimeout() {
        val original = input(first)
        val newerOther = input(other, PaneCatalog(emptyList(), listOf(local)), at + 35 * 60_000)
        val now = at + 35 * 60_000
        val view = overviewView(listOf(original, newerOther), emptyList(), now)
        assertEquals(0, view.counts.working) // only the other gateway is still confirmed
        assertNull(overviewDisplayedWorking(view.counts))
        assertTrue(view.counts.pendingWorking)
        assertEquals(now + OVERVIEW_VALID_MS, view.counts.nextPresentationAtMs)
        val cancel = WorkingHint(first, "local", pane.id, (at + 6_000) * 1000, at + 6_000, working = false)
        assertFalse(overviewView(listOf(original, newerOther), listOf(cancel), now).counts.pendingWorking)
        val next = input(first, PaneCatalog(emptyList(), listOf(local)), at + 6_001)
        val working = cancel.copy(working = true)
        assertFalse(overviewView(listOf(next), listOf(working), at + 6_001).counts.pendingWorking)
        assertFalse(overviewView(listOf(original), emptyList(), at + OVERVIEW_RETAIN_MS).counts.pendingWorking)
    }

    @Test fun anUnobservedRemoteTransitionInvalidatesOnlyItsMachineAndCannotRefreshAnOldSignal() {
        val remote = PaneHost("remote", "connected", false, "linux", at / 1000)
        val changed = WorkingHint(first, "remote", pane.id, (at + 1_000) * 1000, at + 1_000, working = false)
        val refreshedAt = at + 10_000
        val refreshed = input(first, PaneCatalog(listOf(pane.copy(agentStatus = "idle"), pane.copy(host = "remote")),
            listOf(local, remote)), refreshedAt)
        val view = overviewView(listOf(refreshed), listOf(changed), refreshedAt)
        assertEquals(0, view.counts.working)
        assertEquals(1, view.counts.unknown)
        assertFalse(view.rows.single { it.pane.host == "remote" }.current)
        assertFalse(view.counts.pendingWorking)
    }

    @Test fun restoredBookKeepsAnUncheckedBlockedRowBetweenWidgetUpdatesAndOmitsPrivateDetails() {
        val original = input(first, PaneCatalog(listOf(pane.copy(agentStatus = "blocked")), listOf(local)))
        val book = decodeOverviewBook(encodeOverviewBook(listOf(original.stored!!), emptyList()))
        val now = at + 30 * 60_000
        val loaded = original.copy(stored = book.items.single())
        val row = overviewView(listOf(loaded), book.events, now).rows.single()
        assertEquals(at, row.checkedAtMs)
        assertFalse(row.current)
        assertEquals("blocked", row.pane.agentStatus)
        assertEquals("", row.pane.summary)
        assertEquals(pane.id, row.target.find(catalog)?.id)
        assertNull(row.target.find(PaneCatalog(emptyList(), listOf(local))))
        assertTrue(overviewView(listOf(loaded), emptyList(), at + OVERVIEW_RETAIN_MS).rows.isEmpty())
        assertTrue(overviewView(listOf(loaded.copy(stored = null)), emptyList(), now).rows.isEmpty())
    }

    @Test fun repeatedStaleRemoteReadsDoNotRenewLastConfirmedRowsOrWorkingSignal() {
        val remote = PaneHost("remote", "connected", false, "linux", at / 1000)
        val working = pane.copy(host = "remote")
        val prior = input(first, PaneCatalog(listOf(working), listOf(local, remote))).stored!!.sample!!
        val now = at + 30 * 60_000
        val next = input(first, PaneCatalog(listOf(working), listOf(local, remote.copy(stale = true))), now)
        val projected = next.copy(stored = next.stored!!.copy(sample = next.stored.sample!!.retainUnavailableFrom(prior)))
        val view = overviewView(listOf(projected), emptyList(), now)
        assertFalse(view.rows.single().current)
        assertEquals(at, view.rows.single().checkedAtMs)
        assertTrue(view.counts.pendingWorking)
        val expired = overviewView(listOf(projected), emptyList(), at + OVERVIEW_RETAIN_MS)
        assertTrue(expired.rows.isEmpty())
        assertFalse(expired.counts.pendingWorking)
    }

    @Test fun liveCatalogReplacesOnlyItsOwnGatewayGroup() {
        val view = overviewView(listOf(input(first), input(alias), input(other)), emptyList(), at)
        assertEquals(other, overviewLiveRows(view, first.group).single().target.binding)
        assertEquals(2, overviewLiveRows(view, null).size)
    }

    @Test fun targetRequiresTheSameMachinePaneAndTerminalAndASelectableUniqueRow() {
        val target = OverviewTarget(first, "local", "w:p", "terminal")
        assertEquals(pane.id, target.find(catalog)?.id)
        assertNull(target.find(PaneCatalog(listOf(pane.copy(id = "reused")), listOf(local))))
        assertNull(target.find(PaneCatalog(listOf(pane.copy(terminal = "reused")), listOf(local))))
        assertNull(target.find(PaneCatalog(listOf(pane.copy(host = "remote")), listOf(local))))
        assertNull(target.find(PaneCatalog(listOf(pane), listOf(local.copy(status = "local_unavailable")))))
        assertNull(target.find(PaneCatalog(listOf(pane, pane), listOf(local))))
    }
}
