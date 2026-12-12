package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.Pane
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentIconsTest {
    @Test fun mapsTheGatewayAgentFieldToAKind() {
        assertEquals(AgentKind.PI, AgentKind.of("pi"))
        assertEquals(AgentKind.CLAUDE, AgentKind.of("claude"))
        assertEquals(AgentKind.CODEX, AgentKind.of("codex"))
        assertEquals(AgentKind.OTHER, AgentKind.of("gemini"))
        assertEquals(AgentKind.SHELL, AgentKind.of(""))
        assertEquals(AgentKind.SHELL, AgentKind.of("  "))
    }

    @Test fun ignoresCaseAndSurroundingSpaces() {
        assertEquals(AgentKind.CLAUDE, AgentKind.of(" Claude "))
        assertEquals(AgentKind.CODEX, AgentKind.of("CODEX"))
        assertEquals(AgentKind.PI, AgentKind.of("Pi"))
    }

    @Test fun doesNotConfuseNamesThatMerelyContainAnAgentName() {
        assertEquals(AgentKind.OTHER, AgentKind.of("pilot"))
        assertEquals(AgentKind.OTHER, AgentKind.of("codexa"))
    }

    @Test fun followsTheAgentFieldNotThePaneTitle() {
        val pane = Pane("h", "t", "[메인] codex-fan · claude notes", "p", agent = "pi")
        assertEquals(AgentKind.PI, AgentKind.of(pane.agent))
        assertEquals(AgentKind.PI, AgentKind.of(pane.copy(label = "renamed").agent))
    }

    @Test fun everyKindHasItsOwnIconAndLabel() {
        val icons = AgentKind.entries.map { it.icon }
        assertEquals(AgentKind.entries.size, icons.map { it.name }.distinct().size)
        assertTrue(icons.all { it.defaultWidth.value == 16f })
        assertEquals(AgentKind.entries.size, AgentKind.entries.map { it.title }.distinct().size)
    }
}
