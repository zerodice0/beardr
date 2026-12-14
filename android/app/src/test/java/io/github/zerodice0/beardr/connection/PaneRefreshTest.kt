package io.github.zerodice0.beardr.connection

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.*
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class PaneRefreshTest {
    private val local = PaneHost("local", "local", stale = false, platform = "linux")
    private val remote = PaneHost("ssh:box", "connecting", stale = true, platform = "")
    private val pane = Pane("local", "term", "First", "wk:p1", agent = "pi", agentStatus = "working")

    @Test fun onlyMenuReadsWithSelectableCachedRowsYieldToSigning() = runTest {
        var requests = 0
        PaneRefresh(backgroundScope, PaneCatalog(), { requests++; listOf(pane) }, { listOf(local) }, { _, _ -> }).use {
            it.start(refreshNow = false)
            val signing = CompletableDeferred<Unit>()
            it.refreshMenu(signing)
            runCurrent()
            assertEquals(1, requests)
            it.refreshMenu(signing)
            runCurrent()
            assertEquals(1, requests)
            signing.complete(Unit)
            runCurrent()
            assertEquals(2, requests)
            it.refreshMenu(null)
            runCurrent()
            assertEquals(3, requests)
            val aborted = CompletableDeferred<Unit>()
            it.refreshMenu(aborted)
            runCurrent()
            aborted.cancel()
            runCurrent()
            assertEquals(4, requests)
        }
    }

    @Test fun newMenusAndOrdinaryReadsSupersedeOnlyTheWait() = runTest {
        var requests = 0
        PaneRefresh(backgroundScope, PaneCatalog(listOf(pane)), { requests++; listOf(pane) },
            { listOf(local) }, { _, _ -> }).use { refresh ->
            refresh.start(refreshNow = false)
            val old = CompletableDeferred<Unit>()
            val next = CompletableDeferred<Unit>()
            refresh.refreshMenu(old)
            runCurrent()
            refresh.refreshMenu(next)
            old.complete(Unit)
            runCurrent()
            assertEquals(0, requests)
            refresh.refresh()
            runCurrent()
            assertEquals(1, requests)
            assertTrue(next.isActive)
            next.complete(Unit)
            runCurrent()
            assertEquals(1, requests)
            val stalled = CompletableDeferred<Unit>()
            refresh.refreshMenu(stalled)
            advanceTimeBy(10_000)
            runCurrent()
            assertEquals(2, requests)
            stalled.complete(Unit)
            runCurrent()
            assertEquals(2, requests)
        }
    }

    @Test fun verificationStopAndCloseDoNotLeaveDelayedMenuReads() = runTest {
        var requests = 0
        val refresh = PaneRefresh(backgroundScope, PaneCatalog(listOf(pane)), { requests++; listOf(pane) },
            { listOf(local) }, { _, _ -> })
        refresh.start(refreshNow = false)
        val signing = CompletableDeferred<Unit>()
        refresh.refreshMenu(signing)
        runCurrent()
        refresh.refreshAfterClose()
        runCurrent()
        refresh.refreshMenu(signing)
        runCurrent()
        assertNotNull(refresh.reloadAfterCommand())
        refresh.refreshMenu(signing)
        runCurrent()
        refresh.stop()
        refresh.start()
        runCurrent()
        assertEquals(3, requests)
        signing.complete(Unit)
        runCurrent()
        assertEquals(3, requests)
        val late = CompletableDeferred<Unit>()
        refresh.refreshMenu(late)
        runCurrent()
        refresh.close()
        late.complete(Unit)
        runCurrent()
        assertEquals(3, requests)
    }

    @Test fun commandDiscardsPreCommandReadAndNeverReturnsCachedPanesOnFailure() = runTest {
        val prior = CompletableDeferred<List<Pane>>()
        var calls = 0
        val results = mutableListOf<List<Pane>>()
        PaneRefresh(backgroundScope, PaneCatalog(), {
            when (++calls) {
                1 -> prior.await()
                2 -> listOf(pane)
                else -> throw IOException()
            }
        }, { listOf(local) }, { catalog, _ -> results.add(catalog.entries) }).use {
            it.start()
            runCurrent()
            assertEquals(listOf(pane), it.reloadAfterCommand()?.entries)
            prior.complete(emptyList())
            runCurrent()
            assertNull(it.reloadAfterCommand())
            assertEquals(listOf(listOf(pane)), results)
        }
    }

    @Test fun localOnlyRefreshesEveryTenSeconds() = runTest {
        var requests = 0
        PaneRefresh(backgroundScope, PaneCatalog(hosts = listOf(local)), { requests++; emptyList() }, { listOf(local) }, { _, _ -> }).use {
            it.start(refreshNow = false)
            advanceTimeBy(9_999)
            runCurrent()
            assertEquals(0, requests)
            advanceTimeBy(1)
            runCurrent()
            assertEquals(1, requests)
            advanceTimeBy(10_000)
            runCurrent()
            assertEquals(2, requests)
        }
    }

    @Test fun configuredRemoteWithoutAnyPanesRefreshesEveryFiveSecondsAndChangesWhenRemoved() = runTest {
        var requests = 0
        var hosts = listOf(local, remote)
        PaneRefresh(backgroundScope, PaneCatalog(hosts = hosts), { requests++; emptyList() }, { hosts }, { _, _ -> }).use {
            it.start(refreshNow = false)
            advanceTimeBy(4_999)
            runCurrent()
            assertEquals(0, requests)
            advanceTimeBy(1)
            runCurrent()
            assertEquals(1, requests)
            hosts = listOf(local)
            advanceTimeBy(5_000)
            runCurrent()
            assertEquals(2, requests)
            advanceTimeBy(9_999)
            runCurrent()
            assertEquals(2, requests)
            advanceTimeBy(1)
            runCurrent()
            assertEquals(3, requests)
        }
    }

    @Test fun stoppingDisablesBothTimedAndManualReadsAndStartingReadsImmediately() = runTest {
        var requests = 0
        PaneRefresh(backgroundScope, PaneCatalog(hosts = listOf(local)), { requests++; emptyList() }, { listOf(local) }, { _, _ -> }).use {
            it.start()
            runCurrent()
            assertEquals(1, requests)
            it.stop()
            it.refresh()
            advanceTimeBy(60_000)
            runCurrent()
            assertEquals(1, requests)
            it.start()
            runCurrent()
            assertEquals(2, requests)
        }
    }

    @Test fun timerManualRequestAndForegroundEntryDoNotOverlapAnInFlightRead() = runTest {
        var paneRequests = 0
        var hostRequests = 0
        val releasePanes = CompletableDeferred<Unit>()
        val releaseHosts = CompletableDeferred<Unit>()
        val hosts = listOf(local, remote)
        PaneRefresh(backgroundScope, PaneCatalog(hosts = hosts), {
            paneRequests++
            releasePanes.await()
            emptyList()
        }, {
            hostRequests++
            releaseHosts.await()
            hosts
        }, { _, _ -> }).use {
            it.start()
            advanceTimeBy(5_000)
            runCurrent()
            assertEquals(1, paneRequests)
            it.refresh()
            it.stop()
            it.start()
            releasePanes.complete(Unit)
            runCurrent()
            assertEquals(1, paneRequests)
            assertEquals(1, hostRequests)
            it.refresh()
            advanceTimeBy(5_000)
            runCurrent()
            assertEquals(1, paneRequests)
            releaseHosts.complete(Unit)
            runCurrent()
            it.refresh()
            runCurrent()
            assertEquals(2, paneRequests)
            assertEquals(2, hostRequests)
        }
    }

    @Test fun postCloseRefreshDiscardsAnInFlightSnapshot() = runTest {
        var requests = 0
        val blocked = CompletableDeferred<Unit>()
        val snapshots = mutableListOf<PaneCatalog>()
        PaneRefresh(backgroundScope, PaneCatalog(listOf(pane), listOf(local)), {
            if (++requests == 1) { blocked.await(); listOf(pane) } else emptyList()
        }, { listOf(local) }, { next, _ -> snapshots += next }).use {
            it.start()
            runCurrent()
            it.refreshAfterClose()
            runCurrent()
            blocked.complete(Unit)
            runCurrent()
            assertEquals(2, requests)
            assertEquals(1, snapshots.size)
            assertTrue(snapshots.single().panes.isEmpty())
        }
    }

    @Test fun nextPanePrefersTabThenWorkspaceThenHostThenAvailableListOrder() {
        val online = remote.copy(status = "connected", stale = false)
        val stale = remote.copy(id = "ssh:stale")
        val closed = pane.copy(workspaceId = "ws", tabId = "tab")
        val inTab = closed.copy(terminal = "same-tab")
        val inWorkspace = inTab.copy(terminal = "same-workspace", tabId = "other-tab")
        val onHost = inWorkspace.copy(terminal = "same-host", workspaceId = "other-ws")
        val elsewhere = inTab.copy(host = online.id, terminal = "other-host")
        val unavailable = inTab.copy(host = stale.id, terminal = "unavailable")
        val list = listOf(closed, unavailable, elsewhere, onHost, inWorkspace, inTab)
        val expected = listOf("same-tab", "same-workspace", "same-host", "other-host", null)
        val lengths = listOf(6, 5, 4, 3, 2)
        for ((length, terminal) in lengths.zip(expected)) {
            assertEquals(terminal, PaneCatalog(list.take(length), listOf(local, online, stale)).afterClose(closed)?.terminal)
        }
    }

    @Test fun replacementAfterSuccessfulCloseOpensWithFocus() {
        val closed = pane.copy(tabId = "tab")
        val replacement = closed.copy(terminal = "replacement")
        val opens = mutableListOf<Pair<String, Boolean>>()
        val open: (Pane, Boolean) -> Unit = { next, focus -> opens += next.terminal to focus }
        assertTrue(PaneCatalog(listOf(replacement)).openAfterClose(closed, open))
        assertFalse(PaneCatalog().openAfterClose(closed, open))
        assertEquals(listOf("replacement" to true), opens)
    }

    @Test fun closingWorkbenchCancelsTheInFlightReadAndRejectsLaterRefreshes() = runTest {
        var requests = 0
        var hostRequests = 0
        var updates = 0
        val release = CompletableDeferred<Unit>()
        val refresh = PaneRefresh(backgroundScope, PaneCatalog(hosts = listOf(local)), {
            requests++
            release.await()
            emptyList()
        }, { hostRequests++; listOf(local) }, { _, _ -> updates++ })
        refresh.start()
        runCurrent()
        assertEquals(1, requests)
        refresh.close()
        release.complete(Unit)
        refresh.start()
        refresh.refresh()
        advanceTimeBy(30_000)
        runCurrent()
        assertEquals(1, requests)
        assertEquals(0, hostRequests)
        assertEquals(0, updates)
    }

    @Test fun failedPaneReadRetainsLastListButSuccessfulEmptyReadClearsIt() = runTest {
        val initial = PaneCatalog(listOf(pane), listOf(local, remote))
        var result: Pair<PaneCatalog, Boolean>? = null
        var fail = true
        PaneRefresh(backgroundScope, initial, {
            if (fail) throw IOException("list failed")
            emptyList()
        }, { listOf(local) }, { list, fresh -> result = list to fresh }).use {
            it.start()
            runCurrent()
            assertEquals(initial.panes, result!!.first.panes)
            assertFalse(result!!.first.hasRemote)
            assertFalse(result!!.second)
            fail = false
            it.refresh()
            runCurrent()
            assertTrue(result!!.first.panes.isEmpty())
            assertTrue(result!!.second)
        }
    }

    @Test fun hostLookupFailureDoesNotDiscardFreshPaneDataOrAllowUnverifiedRemoteSelection() = runTest {
        val fresh = pane.copy(label = "Renamed")
        val remotePane = pane.copy(host = remote.id)
        var result: PaneCatalog? = null
        PaneRefresh(backgroundScope, PaneCatalog(listOf(pane), listOf(local, remote)), { listOf(fresh, remotePane) },
            { throw IOException("host lookup failed") }, { list, _ -> result = list }).use {
            it.start()
            runCurrent()
            assertEquals(listOf(fresh.label), result!!.visiblePanes.map { it.label })
            assertFalse(result!!.allows(remote.id))
            assertFalse(result!!.hasRemote)
            assertTrue(result!!.allows(local.id))
        }
    }

    @Test fun sharedStateObserverReceivesFreshDataButNeverReceivesPaneFallbackAsSuccess() = runTest {
        val fresh = PaneCatalog(listOf(pane.copy(summary = "live summary")), listOf(local))
        var fail = false
        var observed: Pair<PaneCatalog?, String?>? = null
        var selected: PaneCatalog? = null
        PaneRefresh(backgroundScope, fresh, { error("unexpected split read") }, { error("unexpected split read") },
            { list, _ -> selected = list }, {
                if (fail) throw GatewayFailure("unauthenticated", "registration invalid")
                fresh
            }).use {
            it.observeCatalog = { catalog, _, code -> observed = catalog to code }
            it.start()
            runCurrent()
            assertSame(fresh, observed!!.first)
            fail = true
            it.refresh()
            runCurrent()
            assertEquals("live summary", selected!!.panes.single().summary)
            assertNull(observed!!.first)
            assertEquals("unauthenticated", observed!!.second)
        }
    }

    @Test fun missingCurrentPaneLeavesLastKnownHeadingAndDoesNotSelectAnyOtherPane() {
        val fresh = pane.copy(label = "Renamed", agent = "codex", agentStatus = "done")
        val other = fresh.copy(terminal = "other-term")
        val refreshed = PaneCatalog(listOf(fresh), listOf(local)).updateSelection(pane)!!
        assertEquals("Renamed", refreshed.label)
        assertEquals("codex", refreshed.agent)
        assertEquals("done", refreshed.agentStatus)

        val afterClose = PaneCatalog(listOf(other), listOf(local))
        assertNull(afterClose.find(refreshed))
        assertSame(refreshed, afterClose.updateSelection(refreshed))
        assertEquals(listOf("other-term"), afterClose.visiblePanes.map { it.terminal })
    }

    @Test fun catalogFailurePreservesEntriesButDoesNotAuthorizeRemoteOrVerifyCommand() = runTest {
        val initial = PaneCatalog(listOf(pane, pane.copy(host = remote.id)), listOf(local, remote))
        val updates = mutableListOf<Pair<PaneCatalog, Boolean>>()
        PaneRefresh(backgroundScope, initial, { fail("legacy panes"); emptyList() },
            { fail("legacy hosts"); emptyList() }, { result, fresh -> updates.add(result to fresh) },
            listCatalog = { throw IOException() }).use {
            it.start()
            runCurrent()
            val (result, fresh) = updates.single()
            assertFalse(fresh)
            assertEquals(initial.entries, result.entries)
            assertNull(result.hosts)
            assertFalse(result.allows(remote.id))
            assertNull(it.reloadAfterCommand())
            assertEquals(1, updates.size)
        }
    }
}
