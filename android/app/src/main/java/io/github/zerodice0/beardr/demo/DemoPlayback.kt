package io.github.zerodice0.beardr.demo

import io.github.zerodice0.beardr.connection.Pane
import java.util.Base64
import org.json.JSONObject

/** Pane and keybinding data shared with the web fake transport. */
internal class DemoCatalog(json: String) {
    private val fixture = JSONObject(json)
    val panes: List<Pane> = fixture.getJSONArray("panes").let { list ->
        List(list.length()) { index ->
            val pane = list.getJSONObject(index)
            val host = pane.getJSONObject("host")
            val workspace = pane.getJSONObject("workspace")
            val tab = pane.getJSONObject("tab")
            val hostId = host.getString("id")
            Pane(hostId, pane.getString("terminalId"), pane.getString("label"), pane.getString("paneId"),
                machine = host.getString("label"), workspace = workspace.getString("label"), workspaceId = workspace.getString("id"),
                tab = tab.getString("label"), tabId = tab.getString("id"), agent = pane.optString("agent"),
                agentStatus = pane.optString("agentStatus"), summary = pane.optString("summary"), color = pane.optString("color"),
                project = workspace.optString("repoName"), stateChange = pane.optLong("stateChangeSeq"),
                hostStatus = if (hostId == "local") "local" else "connected", hostPlatform = host.getString("platform"))
        }.also { require(it.isNotEmpty()) }
    }

    fun bindings(host: String): Map<String, List<String>> {
        val values = fixture.getJSONObject("bindings").optJSONObject(host) ?: return emptyMap()
        return values.keys().asSequence().associateWith { key ->
            val chords = values.getJSONArray(key)
            List(chords.length()) { chords.getString(it) }
        }
    }
}

/** A playback session has no process or transport. Its only output is bytes for the local renderer. */
internal class DemoPlayback(recording: String, private val catalog: DemoCatalog, private val render: (bytes: ByteArray, snapshot: Boolean) -> Unit) {
    private val snapshot = JSONObject(recording).let { fixture ->
        val row = fixture.getString("paneText").trimEnd().lines().size + 2
        Base64.getDecoder().decode(fixture.getString("attachBase64")) + "\u001b[?7h\u001b[$row;1H${Tint}beardr›$Reset ".toByteArray()
    }
    private var active: Pane? = null

    fun select(pane: Pane) {
        require(pane in catalog.panes)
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
