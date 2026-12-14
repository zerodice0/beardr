package io.github.zerodice0.beardr

import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit.SECONDS
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import org.junit.Assert.*
import org.junit.Test

class TerminalFontInstallationTest {
    @Test fun openingAndWarmupShareOneInstallation() {
        val fonts = TerminalFontInstallation()
        val installing = CountDownLatch(1)
        val finish = CountDownLatch(1)
        val openStarted = CountDownLatch(1)
        val installs = AtomicInteger()
        val executor = Executors.newFixedThreadPool(2)
        try {
            val warmup = executor.submit {
                fonts.prepareForOpen {
                    installs.incrementAndGet()
                    installing.countDown()
                    check(finish.await(5, SECONDS))
                }
            }
            assertTrue(installing.await(5, SECONDS))
            val open = executor.submit {
                openStarted.countDown()
                fonts.ensureInstalled { installs.incrementAndGet() }
                check(fonts.isReady)
            }
            assertTrue(openStarted.await(5, SECONDS))
            assertFalse(fonts.isReady)
            finish.countDown()
            warmup.get(5, SECONDS)
            open.get(5, SECONDS)
            fonts.ensureInstalled { fail("Installing again would read the resources again") }
            assertEquals(1, installs.get())
        } finally {
            finish.countDown()
            executor.shutdownNow()
        }
    }

    @Test fun openRetriesAfterWarmupFailsAndReportsAnyRemainingFailure() {
        val fonts = TerminalFontInstallation()
        val failure = IOException("font read failed")
        fonts.prepareForOpen { throw failure }
        assertFalse(fonts.isReady)
        assertSame(failure, assertThrows(IOException::class.java) {
            fonts.ensureInstalled { throw failure }
        })
        assertFalse(fonts.isReady)
        var installed = false
        fonts.ensureInstalled { installed = true }
        assertTrue(installed)
        assertTrue(fonts.isReady)
    }

    @Test fun failedNativeClassIsStillReportedAsLinkageErrorWhenOpening() {
        val fonts = TerminalFontInstallation()
        fonts.prepareForOpen { MissingNativeLibrary.install() }
        assertFalse(fonts.isReady)
        assertThrows(NoClassDefFoundError::class.java) {
            fonts.ensureInstalled { MissingNativeLibrary.install() }
        }
        assertFalse(fonts.isReady)
    }

    @Test fun warmupPropagatesCancellationAndDoesNotPreventRetry() {
        val fonts = TerminalFontInstallation()
        val cancellation = CancellationException("warmup cancelled")
        assertSame(cancellation, assertThrows(CancellationException::class.java) {
            fonts.prepareForOpen { throw cancellation }
        })
        assertFalse(fonts.isReady)
        fonts.ensureInstalled {}
        assertTrue(fonts.isReady)
    }

    @Test fun warmupDoesNotSuppressOtherErrors() {
        val fonts = TerminalFontInstallation()
        val error = AssertionError("unexpected failure")
        assertSame(error, assertThrows(AssertionError::class.java) {
            fonts.prepareForOpen { throw error }
        })
        assertFalse(fonts.isReady)
    }

    private object MissingNativeLibrary {
        init { throw UnsatisfiedLinkError("test library unavailable") }
        fun install() = Unit
    }
}
