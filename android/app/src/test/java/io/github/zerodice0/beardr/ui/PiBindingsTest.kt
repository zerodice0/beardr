package io.github.zerodice0.beardr.ui

import org.junit.Assert.*
import org.junit.Test

class PiBindingsTest {
    @Test fun takesFirstHostBindingAndRespectsEmptyArrays() {
        val bindings = PiBindings(parsePiBindings("""{
            "${'$'}schema": "ignored",
            "app.clear": [],
            "tui.input.newLine": ["Option+Return", "ctrl+j"],
            "app.thinking.cycle": "Command+P"
        }"""))
        assertNull(bindings.chord("app.clear", "linux"))
        assertEquals("alt+enter", bindings.chord("tui.input.newLine", "linux"))
        assertEquals("shift+super+p", bindings.chord("app.thinking.cycle", "linux"))
        assertNull(bindings.chord("app.session.new", "linux"))
    }

    @Test fun fallsBackByPlatformButNeverAfterErrorOrDuringLoad() {
        assertEquals("alt+z", PiBindings().chord("tui.editor.undo", "wsl"))
        assertEquals("ctrl+-", PiBindings().chord("tui.editor.undo", "linux"))
        assertNull(PiBindings(loading = true).chord("app.clear", "linux"))
        assertNull(PiBindings(error = "unavailable").chord("app.clear", "linux"))
        assertNull(PiBindings(mapOf("app.clear" to listOf("ctrl+alt+clear"))).chord("app.clear", "linux"))
    }

    @Test fun rejectsInvalidBindings() {
        assertTrue(runCatching { parsePiBindings("[]") }.isFailure)
        assertTrue(runCatching { parsePiBindings("""{"app.clear":["ctrl+c", null]}""") }.isFailure)
    }
}
