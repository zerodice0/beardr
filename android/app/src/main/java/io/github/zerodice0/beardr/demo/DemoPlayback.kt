package io.github.zerodice0.beardr.demo

import io.github.zerodice0.beardr.connection.Pane
import java.util.Base64
import org.json.JSONObject

// Same synthetic machines, workspaces, panes and agent states as the web fake transport.
internal val demoPanes: List<Pane> = run {
    fun pane(id: String, label: String, agent: String = "", state: String = "", sequence: Long = 0,
        summary: String = "", color: String = "", host: String = "local", platform: String = "linux",
        agents: Boolean = false): Pane {
        val local = host == "local"
        return Pane(host, "vt-$id", label, id, machine = if (local) "lab" else host,
            workspace = if (local) "beardr" else "키 설정", workspaceId = if (local) "beardr" else "bindings",
            tab = if (!local) "1" else if (agents) "2" else "개발",
            tabId = if (!local) "pi" else if (agents) "agents" else "dev", agent = agent,
            agentStatus = state, summary = summary, color = color, project = if (local) "beardr" else "",
            stateChange = sequence, hostStatus = if (local) "local" else "connected", hostPlatform = platform)
    }
    listOf(
        pane("p1", "🟧 [메인] orange-beaver", "pi", "working", 8,
            "상단 바와 pane 목록을 herdr 사이드바처럼 다시 그리는 중", "orange"),
        pane("p2", "셸"),
        pane("p3", "Claude Code", "claude", "done", 6, "시험 47개 통과", "blue", agents = true),
        pane("p4", "Codex", "codex", "blocked", 7, "명령 실행 승인을 기다립니다", "green", agents = true),
        pane("p1", "pi · 키 변경", "pi", "idle", summary = "키 설정을 바꾼 호스트", host = "review", platform = "macos"),
        pane("p1", "pi · 빈 목록", "pi", "idle", host = "quiet"),
        pane("p1", "pi · WSL", "pi", "working", summary = "WSL 기본 키로 응답 생성 중", host = "wsl", platform = "wsl"),
    )
}

internal fun demoBindings(host: String): Map<String, List<String>> = when (host) {
    "review" -> mapOf("app.thinking.cycle" to listOf("ctrl+shift+x", "shift+tab"))
    "quiet" -> mapOf("app.thinking.cycle" to emptyList())
    else -> emptyMap()
}

/** A playback session has no process or transport. Its only output is bytes for the local renderer. */
internal class DemoPlayback(recording: String, private val render: (bytes: ByteArray, snapshot: Boolean) -> Unit) {
    private val snapshot = JSONObject(recording).let { fixture ->
        val row = fixture.getString("paneText").trimEnd().lines().size + 2
        Base64.getDecoder().decode(fixture.getString("attachBase64")) + "\u001b[?7h\u001b[$row;1H${Tint}beardr›$Reset ".toByteArray()
    }
    private var active: Pane? = null

    fun select(pane: Pane) {
        require(pane in demoPanes)
        active = pane
        render(snapshot.copyOf(), true)
    }

    fun close() { active = null }

    fun text(data: String) {
        if (active == null) return
        val paste = data.startsWith(PasteStart) && data.endsWith(PasteEnd)
        if (!paste && '\u001b' in data) return // Ignore emulator reports, just like the web demo.
        val echo = buildString {
            for (char in if (paste) data.removeSurrounding(PasteStart, PasteEnd) else data) {
                when (char) {
                    '\r', '\n' -> append("\r\n")
                    '\t' -> append("    ")
                    '\u007f' -> append("\b \b")
                    else -> if (!char.isISOControl()) append(char)
                }
            }
        }
        if (echo.isNotEmpty()) render(echo.toByteArray(), false)
    }

    fun key(chord: String) {
        if (active != null && chord.isNotBlank() && chord.all { it in '!'..'~' }) {
            render("\r\n${Tint}key›$Reset $chord\r\nbeardr› ".toByteArray(), false)
        }
    }

    private companion object {
        const val Tint = "\u001b[38;2;145;221;203m"
        const val Reset = "\u001b[0m"
        const val PasteStart = "\u001b[200~"
        const val PasteEnd = "\u001b[201~"
    }
}
