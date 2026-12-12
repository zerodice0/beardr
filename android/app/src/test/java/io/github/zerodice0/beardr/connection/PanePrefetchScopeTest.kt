package io.github.zerodice0.beardr.connection

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import java.net.UnknownHostException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class PanePrefetchScopeTest {
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun failedPrefetchDoesNotCancelOtherPrefetches() = runTest {
        val failed = IllegalStateException("prefetch fixture")
        val errors = mutableListOf<Throwable>()
        val completed = mutableListOf<Int>()
        val inFlight = CompletableDeferred<Unit>()
        val scope = panePrefetchScope(StandardTestDispatcher(testScheduler), errors::add)
        try {
            scope.launch { inFlight.await(); completed += 1 }
            scope.launch { throw failed }
            runCurrent()
            assertEquals(listOf(failed), errors)
            inFlight.complete(Unit)
            scope.launch { completed += 2 }
            runCurrent()
            assertEquals(listOf(1, 2), completed)
        } finally {
            scope.cancel()
        }
    }

    @Test fun prefetchFailureLogNamesOnlyTheFailureType() {
        val log = panePrefetchFailureLog(UnknownHostException("pane-host.example.ts.net: Name or service not known"))
        assertEquals("Pane challenge prefetch failed: java.net.UnknownHostException", log)
        assertFalse("pane-host" in log)
    }
}
