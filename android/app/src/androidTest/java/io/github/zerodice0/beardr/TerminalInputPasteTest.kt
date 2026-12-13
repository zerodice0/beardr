package io.github.zerodice0.beardr

import android.view.KeyEvent
import android.view.Window
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import androidx.activity.ComponentActivity
import androidx.test.core.app.ActivityScenario
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TerminalInputPasteTest {
    private class Harness(val input: TerminalInputView, val surface: TerminalSurface) {
        val texts = mutableListOf<String>()
        val keys = mutableListOf<String>()
        fun connect(): InputConnection = checkNotNull(input.onCreateInputConnection(EditorInfo()))
    }

    private fun withInput(body: (Harness) -> Unit) {
        ActivityScenario.launch(ComponentActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                lateinit var harness: Harness
                val surface = TerminalSurface(activity, onSize = { _, _, _ -> }, onCursor = {}, onDiagnostic = {}, onContextLost = {})
                val input = TerminalInputView(activity, surface, onText = { harness.texts += it }, onKeys = { harness.keys += it },
                    onScroll = { _, _, _ -> }, onPinch = {}, onFont = {}, onInteract = {}, onLink = { error("Unexpected link: $it") })
                harness = Harness(input, surface)
                activity.setContentView(input)
                body(harness)
            }
        }
    }

    @Test fun windowPreemptsOnlyHandledHardwareKeysForAnActiveUnfocusedTerminal() = withInput { h ->
        val window = (h.input.context as ComponentActivity).window
        val original = window.callback
        var forwarded = 0
        window.callback = object : Window.Callback by original {
            override fun dispatchKeyEvent(event: KeyEvent): Boolean {
                forwarded++
                return false
            }
        }
        var active = false
        window.interceptHerdrKeys { h.input.takeIf { active } }
        fun dispatch(action: Int = KeyEvent.ACTION_DOWN, repeat: Int = 0, flags: Int = 0) =
            window.callback.dispatchKeyEvent(KeyEvent(1, 1, action, KeyEvent.KEYCODE_P, repeat, KeyEvent.META_CTRL_ON, 7, 0, flags))
        var commands = 0
        h.input.herdrKey = { commands++; true }
        h.input.isFocusable = false
        assertFalse(dispatch())
        active = true
        assertFalse(dispatch(flags = KeyEvent.FLAG_SOFT_KEYBOARD))
        assertTrue(dispatch())
        assertTrue(dispatch(repeat = 1))
        assertTrue(dispatch(KeyEvent.ACTION_UP))
        assertEquals(1, commands)
        assertEquals(2, forwarded)

        h.input.isFocusableInTouchMode = true
        assertTrue(h.input.requestFocus())
        assertFalse(dispatch())
        assertEquals(1, commands)
        h.input.isFocusable = false
        h.input.herdrKey = { false }
        assertFalse(dispatch())
        assertEquals(4, forwarded)
    }

    @Test fun herdrConsumesOnlyHardwareAndNeverStealsCompositionLatchesOrPaste() = withInput { h ->
        fun event(action: Int = KeyEvent.ACTION_DOWN, repeat: Int = 0, flags: Int = 0) =
            KeyEvent(1, 1, action, KeyEvent.KEYCODE_P, repeat, KeyEvent.META_CTRL_ON, 7, 0, flags)
        val ime = h.connect()
        var commands = 0
        var cancellations = 0
        h.input.cancelHerdr = { cancellations++ }
        h.input.herdrKey = { candidates ->
            assertEquals("ctrl+p", candidates.first().chord)
            commands++
            true
        }
        assertTrue(h.input.dispatchKeyEventPreIme(event()))
        assertTrue(h.input.dispatchKeyEventPreIme(event(repeat = 1)))
        assertTrue(h.input.dispatchKeyEventPreIme(event(KeyEvent.ACTION_UP)))
        assertEquals(1, commands)
        assertTrue(h.texts.isEmpty() && h.keys.isEmpty())
        h.input.sendHerdrPrefix("ctrl+p")
        assertEquals(listOf("ctrl+p"), h.keys)
        assertFalse(h.input.interceptHerdr(event(flags = KeyEvent.FLAG_SOFT_KEYBOARD)))
        h.input.keyLatches = { setOf("ctrl") }
        assertFalse(h.input.interceptHerdr(event()))
        h.input.keyLatches = { emptySet() }
        ime.sendKeyEvent(event())
        ime.setComposingText("ㅎ", 1)
        assertFalse(h.input.interceptHerdr(event()))
        ime.commitText("한", 1)
        ime.commitText("a\nb", 1)
        assertFalse(h.input.interceptHerdr(event()))
        assertTrue(cancellations > 0)
        assertEquals(1, commands)
    }

    @Test fun multilineCommitWaitsForConfirmationAndIsSentOnce() = withInput { h ->
        val ime = h.connect()
        assertTrue(ime.commitText("echo a\nrm b", 1))
        assertTrue(h.texts.isEmpty() && h.keys.isEmpty())
        val request = checkNotNull(h.input.pasteRequest)
        assertEquals("echo a\nrm b", request.text)
        h.input.resolvePaste(request, true)
        assertEquals(listOf("echo a\nrm b"), h.texts)
        assertNull(h.input.pasteRequest)
        h.input.resolvePaste(request, true)
        assertEquals(1, h.texts.size)
    }

    @Test fun cancellingSendsNeitherTextNorEdits() = withInput { h ->
        val ime = h.connect()
        ime.commitText("a\r\nb", 1)
        val request = checkNotNull(h.input.pasteRequest)
        assertFalse(ime.commitText("late", 1))
        assertFalse(ime.deleteSurroundingText(1, 0))
        h.input.resolvePaste(request, false)
        assertTrue(h.texts.isEmpty() && h.keys.isEmpty())
        assertNull(h.input.pasteRequest)
        // Typing works again afterwards.
        val next = h.connect()
        next.commitText("ab", 1)
        assertEquals(listOf("ab"), h.texts)
    }

    @Test fun staleTerminalOrClosedEditorNeverReceivesTheHeldText() = withInput { h ->
        h.connect().commitText("a\nb", 1)
        val replaced = checkNotNull(h.input.pasteRequest)
        h.surface.generation++
        h.input.resolvePaste(replaced, true)
        assertTrue(h.texts.isEmpty())

        h.surface.generation++
        h.connect().commitText("c\nd", 1)
        val closed = checkNotNull(h.input.pasteRequest)
        h.input.closeEditor()
        assertNull(h.input.pasteRequest)
        h.input.resolvePaste(closed, true)
        assertTrue(h.texts.isEmpty())

        h.connect().commitText("e\nf", 1)
        val unready = checkNotNull(h.input.pasteRequest)
        h.input.setImeReady(false)
        assertNull(h.input.pasteRequest)
        h.input.resolvePaste(unready, true)
        assertTrue(h.texts.isEmpty() && h.keys.isEmpty())
    }

    @Test fun controlCharactersAreDroppedFromMultiCharacterCommits() = withInput { h ->
        h.connect().commitText("a\u001b[201~b\u009b", 1)
        assertEquals(listOf("a[201~b"), h.texts)
        assertNull(h.input.pasteRequest)
    }

    @Test fun unmodifiedEscapeRemainsLiteralAndStandaloneLineBreaksSendEnter() = withInput { h ->
        val ime = h.connect()
        assertTrue(ime.commitText("\u001b", 1))
        assertEquals(listOf("\u001b"), h.texts)
        assertTrue(h.keys.isEmpty())
        assertNull(h.input.pasteRequest)

        assertTrue(ime.commitText("\n", 1))
        assertEquals(listOf("enter"), h.keys)
        assertTrue(ime.commitText("\r\n", 1))
        assertEquals(listOf("enter", "enter"), h.keys)
        assertEquals(listOf("\u001b"), h.texts)
        assertNull(h.input.pasteRequest)
    }

    @Test fun hangulCompositionAndCommitStayLocalUntilCommitted() = withInput { h ->
        val ime = h.connect()
        ime.setComposingText("ㅎ", 1)
        ime.setComposingText("하", 1)
        ime.setComposingText("한", 1)
        assertTrue(h.texts.isEmpty())
        ime.commitText("한글", 1)
        assertEquals("한글", h.texts.joinToString(""))
        assertNull(h.input.pasteRequest)
    }
}
