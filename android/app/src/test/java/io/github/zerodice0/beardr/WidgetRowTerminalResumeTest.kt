package io.github.zerodice0.beardr

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WidgetRowTerminalResumeTest {
    private val gate = WidgetRowTerminalResume()
    private val resumed = mutableListOf<String>()
    private var selected = "previous"

    private fun resumeSelectedTerminal() = gate.whenReady { resumed.add(selected) }

    @Test fun `ordinary resume reconnects the selected terminal`() {
        resumeSelectedTerminal()
        assertEquals(listOf("previous"), resumed)
    }

    @Test fun `resume during row validation waits until the target replaces the old terminal`() {
        val request = gate.hold()
        resumeSelectedTerminal()
        assertTrue(resumed.isEmpty())

        selected = "target"
        assertTrue(gate.release(request))
        resumeSelectedTerminal()
        assertEquals(listOf("target"), resumed)
    }

    @Test fun `rejected or cancelled row releases the existing terminal for resume`() {
        val request = gate.hold()
        resumeSelectedTerminal()
        assertTrue(resumed.isEmpty())

        assertTrue(gate.release(request))
        resumeSelectedTerminal()
        assertEquals(listOf("previous"), resumed)
    }

    @Test fun `finishing a superseded row cannot resume the terminal`() {
        val previous = gate.hold()
        val current = gate.hold()
        assertFalse(gate.release(previous))
        resumeSelectedTerminal()
        assertTrue(resumed.isEmpty())

        selected = "latest"
        assertTrue(gate.release(current))
        resumeSelectedTerminal()
        assertEquals(listOf("latest"), resumed)
    }
}
