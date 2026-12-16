package io.github.zerodice0.beardr

import android.content.res.Configuration
import android.os.SystemClock
import android.view.MotionEvent
import androidx.activity.ComponentActivity
import androidx.test.core.app.ActivityScenario
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

class TerminalInputViewTest {
    @Test fun marginTapUsesViewDensityAndCursorVisibilityAndClicksBeforeRequestingKeyboard() {
        val cursorDrawn = CountDownLatch(1)
        val clicks = LinkedBlockingQueue<Pair<String, Boolean>>()
        lateinit var input: TerminalInputView
        lateinit var surface: TerminalSurface
        var cols = 0
        var rows = 0
        ActivityScenario.launch(ComponentActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val context = activity.createConfigurationContext(Configuration().apply { densityDpi = 320 })
                // Start in the outer alternate screen, as herdr terminal attach does.
                val snapshot = "\u001b[?1049h\u001b[?25h\u001b[2 q\u001b[2;3H".encodeToByteArray()
                surface = TerminalSurface(context, onSize = { grid, _, _ ->
                    input.cellSize = grid.copyOfRange(2, 4)
                    cols = grid[0]
                    rows = grid[1]
                    surface.receive(surface.generation, snapshot, snapshot = true) {}
                }, onCursor = {
                    if ((surface.cursorPositions()?.get(2) ?: 0) > 0) cursorDrawn.countDown()
                }, onDiagnostic = {}, onContextLost = {})
                input = TerminalInputView(context, surface,
                    onText = { clicks.add(it to input.isFocusableInTouchMode) }, onKeys = {}, onScroll = { _, _, _ -> },
                    onPinch = {}, onFont = {}, onInteract = {}, onLink = { error("Unexpected link: $it") },
                    mouseTarget = { w, h -> TerminalMouseTarget(cols, rows, w, h, true, 0) })
                // Keep this tap on the strict cursor fallback rather than the full shell row.
                input.paneAgent = "pi"
                surface.setTerminalFontSize(26)
                surface.observeCursor = true
                input.isFocusableInTouchMode = false
                activity.setContentView(input)
            }
            assertTrue("No cursor drawn for the test snapshot", cursorDrawn.await(10, TimeUnit.SECONDS))

            var tapX = 0f
            var tapY = 0f
            var coveredPoint: Pair<Float, Float>? = null
            val visibilityChecks = mutableListOf<Pair<Float, Float>>()
            lateinit var windowCenter: Pair<Float, Float>
            lateinit var windowTap: Pair<Float, Float>
            val click = "\u001b[<0;4;2M\u001b[<0;4;2m"
            scenario.onActivity {
                val rect = checkNotNull(surface.cursorPositions())
                assertEquals(320, input.resources.displayMetrics.densityDpi)
                // Ten pixels lies outside the 1x padding but inside the 2x padding for this cell.
                assertTrue(rect[2] >= 20)
                tapX = rect[0] + rect[2] + 10f
                tapY = rect[1] + rect[3] / 2f
                val location = IntArray(2)
                input.getLocationInWindow(location)
                windowCenter = (location[0] + rect[0] + rect[2] / 2f) to (location[1] + tapY)
                windowTap = (location[0] + tapX) to (location[1] + tapY)
                // Cover just the cursor center, not the tap in the neighboring cell.
                coveredPoint = windowCenter
                input.caretCoveredInWindow = { x, y ->
                    val point = x to y
                    visibilityChecks.add(point)
                    point == coveredPoint
                }
                tap(input, tapX, tapY)
            }
            assertEquals(click to false, clicks.poll(5, TimeUnit.SECONDS))
            scenario.onActivity {
                assertEquals(listOf(windowCenter, windowCenter), visibilityChecks)
                assertFalse(input.isFocusableInTouchMode)
                coveredPoint = null
                visibilityChecks.clear()
                tap(input, tapX, tapY)
            }
            assertEquals(click to false, clicks.poll(5, TimeUnit.SECONDS))
            scenario.onActivity {
                assertEquals(listOf(windowCenter, windowCenter), visibilityChecks)
                assertTrue("A visible cursor margin tap should reach showKeyboard after the click",
                    input.isFocusableInTouchMode)
                assertTrue("The input view should receive focus for the keyboard request", input.isFocused)
                assertTrue(clicks.isEmpty())
                input.closeEditor()
                input.isFocusableInTouchMode = false
                input.paneAgent = null
                // The shell row depends on the tap's visibility, not the cursor center's.
                coveredPoint = windowTap
                tap(input, tapX, tapY)
            }
            assertEquals(click to false, clicks.poll(5, TimeUnit.SECONDS))
            scenario.onActivity {
                assertFalse("A covered shell tap must not request the keyboard", input.isFocusableInTouchMode)
                coveredPoint = windowCenter
                tap(input, tapX, tapY)
            }
            assertEquals(click to false, clicks.poll(5, TimeUnit.SECONDS))
            scenario.onActivity {
                assertTrue("A visible shell tap should request the keyboard after the click", input.isFocusableInTouchMode)
                assertTrue("The visible shell row is a target in the attach alternate screen", input.isFocused)
                assertTrue(clicks.isEmpty())
            }
        }
    }

    @Test fun ompKeyboardPansWithoutResizingAndTapsKeepTheirTerminalRow() {
        val drawn = CountDownLatch(1)
        val clicks = LinkedBlockingQueue<String>()
        val sizes = LinkedBlockingQueue<Int>()
        lateinit var input: TerminalInputView
        lateinit var surface: TerminalSurface
        var rows = 0
        var cols = 0
        var fullHeight = 0
        ActivityScenario.launch(ComponentActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                surface = TerminalSurface(activity, onSize = { grid, _, _ ->
                    input.cellSize = grid.copyOfRange(2, 4)
                    sizes.add(grid[1])
                    if (rows == 0) {
                        cols = grid[0]
                        rows = grid[1]
                        val snapshot = "\u001b[?1049h\u001b[${rows};1Hstatus\u001b[${rows - 2};2H\u001b[?25h"
                        surface.receive(surface.generation, snapshot.encodeToByteArray(), snapshot = true) {}
                    }
                }, onCursor = {
                    input.cursorChanged()
                    if ((surface.cursorPositions()?.get(5) ?: -1) > 0) drawn.countDown()
                }, onDiagnostic = {}, onContextLost = {})
                input = TerminalInputView(activity, surface, onText = { clicks.add(it) }, onKeys = {},
                    onScroll = { _, _, _ -> }, onPinch = {}, onFont = {}, onInteract = {}, onLink = {},
                    mouseTarget = { w, h -> TerminalMouseTarget(cols, rows, w, h, true, 0) })
                input.paneAgent = "omp"
                surface.observeCursor = true
                activity.setContentView(android.widget.FrameLayout(activity).apply { addView(input) })
            }
            assertTrue(drawn.await(10, TimeUnit.SECONDS))
            fun keyboard(open: Boolean) {
                val layout = CountDownLatch(1)
                scenario.onActivity {
                    if (open) fullHeight = input.height
                    val inset = if (open) fullHeight / 3 else 0
                    input.addOnLayoutChangeListener(object : android.view.View.OnLayoutChangeListener {
                        override fun onLayoutChange(v: android.view.View, l: Int, t: Int, r: Int, b: Int,
                            oldL: Int, oldT: Int, oldR: Int, oldB: Int) {
                            v.removeOnLayoutChangeListener(this)
                            layout.countDown()
                        }
                    })
                    input.imeViewport = TerminalImeViewport(inset, inset)
                    input.layoutParams = input.layoutParams.apply { height = fullHeight - inset }
                }
                assertTrue(layout.await(5, TimeUnit.SECONDS))
            }
            keyboard(true)
            scenario.onActivity {
                val (w, h) = input.cellSize
                assertEquals(fullHeight, surface.height)
                assertTrue(input.scrollY > 0)
                assertEquals(rows * h, input.height + input.scrollY)
                tap(input, 3.5f * w, (rows - 4.5f) * h - input.scrollY)
            }
            assertEquals("\u001b[<0;4;${rows - 4}M\u001b[<0;4;${rows - 4}m", clicks.poll(5, TimeUnit.SECONDS))
            keyboard(false)
            scenario.onActivity {
                assertEquals(0, input.scrollY)
                assertEquals(fullHeight, input.height)
                assertEquals(listOf(rows), sizes.toList())
            }
        }
    }

    private fun tap(view: TerminalInputView, x: Float, y: Float) {
        val time = SystemClock.uptimeMillis()
        for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
            val event = MotionEvent.obtain(time, time, action, x, y, 0)
            try {
                assertTrue(view.onTouchEvent(event))
            } finally {
                event.recycle()
            }
        }
    }
}
