package io.github.zerodice0.beardr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TerminalTapClickTest {
    private val target = TerminalMouseTarget(cols = 5, rows = 4, cellWidth = 20, cellHeight = 30,
        inputReady = true, scrollRevisionAtBottom = 0)
    private val caret = TerminalTapTarget(link = null, keyboardHit = true)

    private fun click(at: TerminalMouseTarget = target, x: Float = 79.5f, y: Float = 90f) = at.tapClick(x, y)

    @Test fun oneInputContainsLeftPressAndReleaseAtTheOneBasedCell() {
        assertEquals("\u001b[<0;4;4M\u001b[<0;4;4m", click())
        assertEquals("\u001b[<0;1;1M\u001b[<0;1;1m", click(x = 0f, y = 0f))
    }

    @Test fun releasePositionClampsToBothGridEdges() {
        assertEquals("\u001b[<0;1;4M\u001b[<0;1;4m", click(x = -100f, y = 999f))
        assertEquals("\u001b[<0;5;1M\u001b[<0;5;1m", click(x = 999f, y = -100f))
    }

    @Test fun noClickWhenBottomIsUnconfirmedGridIsMissingOrInputIsNotReady() {
        assertNull(click(at = target.copy(scrollRevisionAtBottom = null)))
        assertNull(click(at = target.copy(cols = 0)))
        assertNull(click(at = target.copy(rows = 0)))
        assertNull(click(at = target.copy(inputReady = false)))
    }

    private inner class AsyncTap(first: TerminalTapTarget = caret) {
        var mouse = target
        var candidate: TerminalTapTarget? = first
        val actions = mutableListOf<String>()
        lateinit var finish: (TerminalTapTarget) -> Unit
        var composing = "한"

        fun start() = resolveTerminalTap(79.5f, 90f, mouseTarget = { mouse }, readTarget = { finish = it },
            takeCandidate = { candidate.also { candidate = null } }, openLink = { actions.add(it.url) },
            externalInput = { send ->
                dispatchTerminalExternalInput({ if (composing.isNotEmpty()) actions.add(composing) }, { composing = "" }, send)
            }, sendClick = { actions.add(it) }, openKeyboard = { actions.add("keyboard") })
    }

    @Test fun resolvedCaretTapCommitsCompositionThenClicksAndOpensKeyboard() {
        val tap = AsyncTap()
        tap.start()
        assertEquals(emptyList<String>(), tap.actions)
        tap.finish(caret)
        tap.finish(caret)
        assertEquals(listOf("한", "\u001b[<0;4;4M\u001b[<0;4;4m", "keyboard"), tap.actions)
        assertEquals("", tap.composing)
    }

    @Test fun mouseClickDoesNotDependOnAKeyboardTarget() {
        val mouseOnly = TerminalTapTarget(link = null, keyboardHit = false)
        val tap = AsyncTap(mouseOnly)
        tap.start()
        tap.finish(mouseOnly)
        assertEquals(listOf("한", "\u001b[<0;4;4M\u001b[<0;4;4m"), tap.actions)
    }

    @Test fun staleClickStateAndCancelledLookupDoNotSendClickOrCommit() {
        for (changed in listOf(target.copy(inputReady = false), target.copy(cellWidth = 21),
            target.copy(cols = 6), target.copy(scrollRevisionAtBottom = null), target.copy(scrollRevisionAtBottom = 1))) {
            val tap = AsyncTap()
            tap.start()
            tap.mouse = changed
            tap.finish(caret)
            assertEquals(listOf("keyboard"), tap.actions)
            assertEquals("한", tap.composing)
        }
        val cancelled = AsyncTap()
        cancelled.start()
        cancelled.candidate = null
        cancelled.finish(caret)
        assertEquals(emptyList<String>(), cancelled.actions)
    }

    @Test fun blockedLinksConsumeTapsWithoutClickingAndMatchingOpenLinksOnlyOpen() {
        val blocked = TerminalTapTarget(link = TerminalLinkHit.Blocked, keyboardHit = false)
        for ((first, last) in listOf(blocked to blocked, caret to blocked, blocked to caret)) {
            val tap = AsyncTap(first)
            tap.start()
            tap.finish(last)
            assertEquals(emptyList<String>(), tap.actions)
        }
        val url = "https://example.test/"
        val open = TerminalTapTarget(link = TerminalLinkHit.Open(TerminalLink(url, "osc")), keyboardHit = false)
        val tap = AsyncTap(open)
        tap.start()
        tap.finish(open)
        assertEquals(listOf(url), tap.actions)
    }

    @Test fun onlyAnUnconsumedTapCandidateResolvesToATarget() {
        fun release(isTap: Boolean = true, dismissedDpad: Boolean = false, selecting: Boolean = false,
            hasTapCandidate: Boolean = true) = terminalTouchRelease(isTap, dismissedDpad, selecting, hasTapCandidate)

        assertEquals(TerminalTouchRelease.RESOLVE_TAP, release())
        assertEquals(TerminalTouchRelease.IGNORE, release(dismissedDpad = true))
        // A down event that dismisses the selection does not create a tap candidate.
        assertEquals(TerminalTouchRelease.IGNORE, release(hasTapCandidate = false))
        assertEquals(TerminalTouchRelease.FINISH_SELECTION, release(selecting = true))
        assertEquals(TerminalTouchRelease.IGNORE, release(isTap = false))
    }
}
