package io.github.zerodice0.beardr

import org.junit.Assert.*
import org.junit.Test

class TerminalMouseDragTest {
    private val live = TerminalMouseTarget(cols = 5, rows = 4, cellWidth = 20, cellHeight = 30,
        inputReady = true, scrollRevisionAtBottom = 0)
    private val output = mutableListOf<String>()
    private val drag = TerminalMouseDrag({ send -> output += "한"; send() }, { output += it })

    @Test fun commitsCompositionThenReportsStartChangedCellsAndReleaseWithClamping() {
        drag.start(true, -25f, -30f) { live }
        assertTrue(drag.ownsStroke)
        drag.move(live, 19f, 29f)
        drag.move(live, 20f, 30f)
        drag.move(live, 30f, 40f)
        drag.move(live, 300f, 450f)
        drag.move(live, 500f, 600f)
        drag.finish(live, -25f, 600f)
        assertEquals(listOf("한", "\u001b[<0;1;1M", "\u001b[<32;2;2M", "\u001b[<32;5;4M", "\u001b[<0;1;4m"), output)
    }

    @Test fun disabledModeAndUnavailableTargetsLeaveStrokeToOrdinaryHandling() {
        drag.start(false, 20f, 30f) { fail("Disabled mode must not look up a target"); live }
        for (target in listOf(null, live.copy(scrollRevisionAtBottom = null), live.copy(inputReady = false),
            live.copy(cols = 0), live.copy(cellHeight = 0))) {
            drag.start(true, 20f, 30f) { target }
            assertFalse(drag.ownsStroke)
            drag.move(target, 80f, 90f)
            drag.finish(target, 80f, 90f)
        }
        drag.interruptIf(cancelled = true, extraPointer = false)
        assertTrue(output.isEmpty())
    }

    @Test fun cancelAndSecondPointerReleaseLastCellExactlyOnceWithoutStartingScroll() {
        for (cancelled in listOf(true, false)) {
            drag.beginStroke()
            output.clear()
            drag.start(true, 20f, 30f) { live }
            drag.move(live, 40f, 60f)
            assertFalse(drag.interruptIf(cancelled = false, extraPointer = false))
            assertTrue(drag.interruptIf(cancelled, extraPointer = !cancelled))
            assertTrue(drag.ownsStroke)
            drag.move(live, 80f, 90f)
            drag.finish(live, 80f, 90f)
            assertEquals(listOf("한", "\u001b[<0;2;2M", "\u001b[<32;3;3M", "\u001b[<0;3;3m"), output)
        }
        drag.beginStroke()
        assertFalse(drag.ownsStroke)
    }

    @Test fun changedGridOrScrollStateEndsDragAtLastReportedCell() {
        for (changed in listOf(live.copy(cellWidth = 25), live.copy(scrollRevisionAtBottom = null), live.copy(inputReady = false))) {
            drag.beginStroke()
            output.clear()
            drag.start(true, 20f, 30f) { live }
            drag.move(changed, 80f, 90f)
            drag.finish(live, 80f, 90f)
            assertEquals(listOf("한", "\u001b[<0;2;2M", "\u001b[<0;2;2m"), output)
        }
    }
}
