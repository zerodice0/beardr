package io.github.zerodice0.beardr

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.ui.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class HerdrKeysTest {
    private val pane = Pane("ssh:office", "term", "shell", "p1", workspaceId = "w1", tabId = "t1")
    private val prefix = HerdrChord("p", setOf("ctrl"))
    private fun key(key: String, vararg mods: String) = HerdrChord(key, mods.toSet())
    private val keys = checkNotNull(HerdrKeys.parse(JSONObject("""{
        "source":"config", "prefix":{"mods":["ctrl"],"key":"p"},
        "commands":[
            {"command":"future","prefix":true,"mods":[],"key":"x"},
            {"command":"new-tab","prefix":true,"mods":["shift"],"key":"t"},
            {"command":"split-right","prefix":true,"mods":[],"key":"ㅍ"},
            {"command":"tab-prev","prefix":false,"mods":["shift","ctrl"],"key":"h"},
            {"command":"goto","prefix":true,"mods":["ctrl"],"key":"g"}],
        "unsupported":[{"prefix":true,"mods":[],"key":"d"}]
    }""")))

    @Test fun prefixWaitsCancelsAndSendsTheLiteralAsOneLogicalKey() {
        assertEquals(HerdrEffect.Wait, keys.match(false, listOf(prefix)))
        assertEquals(HerdrEffect.Send("ctrl+p"), keys.match(true, listOf(prefix)))
        assertEquals(HerdrEffect.Cancel, keys.match(true, listOf(key("esc"))))
        assertEquals(HerdrEffect.Run(HerdrAction.GOTO), keys.match(true, listOf(key("g", "ctrl"))))
        assertEquals(HerdrEffect.Pass, keys.match(false, listOf(key("g", "ctrl"))))
        for (letter in listOf("d", "q")) {
            assertEquals(HerdrEffect.Unsupported, keys.match(true, listOf(key(letter))))
            assertEquals(HerdrEffect.Pass, keys.match(false, listOf(key(letter))))
        }
    }

    @Test fun directBindingsAndPhysicalLettersBeforeGeneratedJamo() {
        assertEquals(HerdrEffect.Run(HerdrAction.PREVIOUS), keys.match(false, listOf(key("h", "ctrl", "shift"))))
        assertEquals(HerdrEffect.Run(HerdrAction.NEW_TAB), keys.match(true, listOf(key("t", "shift"), key("ㅍ"))))
        assertEquals(HerdrEffect.Run(HerdrAction.SPLIT_RIGHT), keys.match(true, listOf(key("v"), key("ㅍ"))))
        val ambiguous = keys.copy(commands = keys.commands + HerdrBinding(true, key("ㅍ"), HerdrAction.NEW_TAB))
        assertEquals(HerdrEffect.Unsupported, ambiguous.match(true, listOf(key("ㅍ"))))
    }

    @Test fun generatedSymbolsMatchGatewayNamesAfterPrefix() {
        for ((symbol, name) in listOf("," to "comma", "`" to "backtick", "&" to "ampersand",
            "+" to "plus", "-" to "minus", " " to "space")) {
            val configured = keys.copy(commands = listOf(HerdrBinding(true, key(name), HerdrAction.GOTO)))
            assertEquals(name, HerdrEffect.Run(HerdrAction.GOTO), configured.match(true, listOf(key(symbol))))
            assertEquals(name, HerdrEffect.Run(HerdrAction.GOTO), configured.match(true, listOf(key(name))))
            assertEquals(name, HerdrEffect.Pass, configured.match(false, listOf(key(symbol))))
        }
    }

    @Test fun symbolMatchingKeepsModifiersAndRespectsPrefixAndUnsupportedBindings() {
        val configured = keys.copy(prefix = key("comma", "ctrl"), commands = listOf(
            HerdrBinding(false, key("plus", "ctrl", "shift"), HerdrAction.NEXT)))
        val comma = listOf(key(",", "ctrl"))
        assertEquals(HerdrEffect.Wait, configured.match(false, comma))
        assertEquals(HerdrEffect.Send("ctrl+comma"), configured.match(true, comma))
        val plus = listOf(key("+", "ctrl", "shift"))
        assertEquals(HerdrEffect.Run(HerdrAction.NEXT), configured.match(false, plus))
        assertEquals(HerdrEffect.Pass, configured.match(false, listOf(key("+", "ctrl"))))
        val blocked = configured.copy(unsupported = setOf(false to key("plus", "ctrl", "shift")))
        assertEquals(HerdrEffect.Pass, blocked.match(false, plus))
    }

    @Test fun unavailableKeysNeverStartHardwareInterceptionButTouchMenuCanCancel() {
        val none = HerdrKeys.parse(JSONObject("""{"source":"unavailable","prefix":null,"commands":[],"unsupported":[]}"""))
        assertNull(none)
        assertEquals(HerdrEffect.Pass, none.match(false, listOf(prefix)))
        assertEquals(HerdrEffect.Cancel, none.match(true, listOf(key("esc"))))
        assertTrue(PiBindings().conflicts("ctrl+p", "linux"))
        assertFalse(PiBindings().conflicts("ctrl+alt+shift+p", "linux"))
    }

    @Test fun allCommandsIncludeWorkspaceNotTabOrFocusAndGotoIsLocal() {
        for (action in HerdrAction.entries - HerdrAction.GOTO) {
            val request = action.request(pane)
            assertEquals("w1", request.getString("workspaceId"))
            assertEquals("ssh:office", request.getString("hostId"))
            assertEquals("term", request.getString("terminalId"))
            assertEquals("p1", request.getString("paneId"))
            assertEquals(if (action == HerdrAction.NEW_TAB) 5 else 6, request.length())
            val command = request.getString("command")
            when (action) {
                HerdrAction.NEW_TAB -> assertEquals("new-tab", command)
                HerdrAction.NEXT, HerdrAction.PREVIOUS -> {
                    assertEquals("tab-step", command)
                    assertEquals(if (action == HerdrAction.NEXT) 1 else -1, request.getInt("delta"))
                }
                else -> {
                    assertEquals(if (action.id.startsWith("split")) "split" else "pane-neighbor", command)
                    assertEquals(action.id.substringAfter('-'), request.getString("direction"))
                }
            }
        }
        assertTrue(runCatching { HerdrAction.GOTO.request(pane) }.isFailure)
    }

    @Test fun destinationRequiresExactFreshUniqueAndSelectableIdentity() {
        val target = pane.commandTarget()
        assertEquals(pane, target.find(pane.host, listOf(pane)))
        assertNull(target.find(pane.host, listOf(pane, pane)))
        val others = listOf(pane.copy(selectable = false), pane.copy(id = "p2"), pane.copy(terminal = "other"),
            pane.copy(host = "local"), pane.copy(workspaceId = "w2"), pane.copy(tabId = "t2"))
        assertNull(target.find(pane.host, others))
        assertFalse(pane.copy(workspaceId = "").canCommand())
    }

    @Test fun keyBarsKeepOldProfilesAndRoundTripOnlyOneMenu() {
        for (profile in KeyProfile.entries) {
            val defaults = defaultKeys(profile)
            val menu = defaults.single { it.isHerdr }
            val legacy = defaults - menu
            assertEquals(legacy, decodeKeyBar(encodeKeyBar(legacy), profile))
            assertEquals(defaults, decodeKeyBar(encodeKeyBar(defaults), profile))
            assertTrue(runCatching { decodeKeyBar(encodeKeyBar(defaults + menu), profile) }.isFailure)
        }
    }
}
