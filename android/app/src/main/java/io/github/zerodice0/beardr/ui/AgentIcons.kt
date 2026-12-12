package io.github.zerodice0.beardr.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

/** What a drawer row shows to tell panes apart: the agent running in the pane, or a plain shell. */
internal enum class AgentKind(val title: String) {
    PI("pi"), CLAUDE("Claude Code"), CODEX("Codex"), OTHER("에이전트"), SHELL("터미널");

    companion object {
        /** Maps the gateway's `agent` field, never the pane title, so a renamed pane keeps its icon. */
        fun of(agent: String): AgentKind {
            val name = agent.trim().lowercase()
            return when {
                name.isEmpty() -> SHELL
                name == "pi" -> PI
                name == "claude" || name.startsWith("claude-") || name.startsWith("claude_") || name == "claude code" -> CLAUDE
                name == "codex" || name.startsWith("codex-") || name.startsWith("codex_") -> CODEX
                else -> OTHER
            }
        }
    }
}

internal val AgentKind.icon: ImageVector
    get() = when (this) {
        AgentKind.PI -> AgentIcons.Pi
        AgentKind.CLAUDE -> AgentIcons.Claude
        AgentKind.CODEX -> AgentIcons.Codex
        AgentKind.OTHER -> AgentIcons.Other
        AgentKind.SHELL -> AgentIcons.Terminal
    }

/** Monochrome 24 × 24 strokes, drawn to read at 16 dp next to a row title. */
internal object AgentIcons {
    val Pi = vector("pi") {
        strokePath("M5 7.5h14M9 7.5c0 4-.5 7-2 9.5M15 7.5v7.5c0 1.5 1 2 3 2")
    }
    val Claude = vector("Claude Code") {
        strokePath("M12 3v18M3 12h18M5.6 5.6l12.8 12.8M18.4 5.6 5.6 18.4")
    }
    val Codex = vector("Codex") {
        strokePath("M12 3l7.8 4.5v9L12 21l-7.8-4.5v-9Z")
        strokePath("M9.5 10l2.5 2-2.5 2M13 14.5h2.5")
    }
    val Other = vector("에이전트") {
        strokePath("M12 3c.8 5 4 8.2 9 9-5 .8-8.2 4-9 9-.8-5-4-8.2-9-9 5-.8 8.2-4 9-9Z")
    }
    // Same chevron-and-underscore the status marker uses for shells.
    val Terminal = vector("터미널") {
        strokePath("M3 6l7 6-7 6M12 18h9")
    }

    private fun vector(name: String, draw: ImageVector.Builder.() -> Unit) =
        ImageVector.Builder(name, 16.dp, 16.dp, 24f, 24f).apply(draw).build()

    private fun ImageVector.Builder.strokePath(data: String) {
        addPath(addPathNodes(data), stroke = SolidColor(Color.Black), strokeLineWidth = 2f,
            strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round)
    }
}
