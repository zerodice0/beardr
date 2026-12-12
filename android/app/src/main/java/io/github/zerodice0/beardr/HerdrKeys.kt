package io.github.zerodice0.beardr

import io.github.zerodice0.beardr.connection.Pane
import org.json.JSONObject

internal enum class HerdrAction(val id: String, val label: String) {
    NEW_TAB("new-tab", "새 탭"), SPLIT_RIGHT("split-right", "오른쪽 분할"), SPLIT_DOWN("split-down", "아래로 분할"),
    PREVIOUS("tab-prev", "이전 탭"), NEXT("tab-next", "다음 탭"),
    LEFT("pane-left", "왼쪽 pane"), RIGHT("pane-right", "오른쪽 pane"),
    UP("pane-up", "위쪽 pane"), DOWN("pane-down", "아래쪽 pane"), GOTO("goto", "에이전트 선택");

    fun request(pane: Pane): JSONObject {
        val body = JSONObject().put("hostId", pane.host).put("paneId", pane.id)
            .put("terminalId", pane.terminal).put("workspaceId", pane.workspaceId)
        return when (this) {
            NEW_TAB -> body.put("command", id)
            SPLIT_RIGHT, SPLIT_DOWN -> body.put("command", "split").put("direction", id.substringAfter('-'))
            PREVIOUS, NEXT -> body.put("command", "tab-step").put("delta", if (this == NEXT) 1 else -1)
            LEFT, RIGHT, UP, DOWN -> body.put("command", "pane-neighbor").put("direction", id.substringAfter('-'))
            GOTO -> error("Agent picker is local")
        }
    }
}

internal data class HerdrTarget(val pane: String, val terminal: String, val workspace: String, val tab: String) {
    fun find(host: String, panes: List<Pane>): Pane? = panes.singleOrNull {
        it.selectable && it.host == host && it.terminal == terminal && it.id == pane &&
            it.workspaceId == workspace && it.tabId == tab
    }
}

internal fun Pane.commandTarget() = HerdrTarget(id, terminal, workspaceId, tabId)
internal fun Pane.canCommand() = selectable && id.isNotBlank() && terminal.isNotBlank() && workspaceId.isNotBlank()

private val modifierOrder = listOf("ctrl", "alt", "shift", "super")
internal data class HerdrChord(val key: String, val mods: Set<String>) {
    val chord get() = (modifierOrder.filter { it in mods } + key).joinToString("+")

    // KeyEvent can produce a glyph where the gateway uses a named printable key.
    fun normalized() = when (key) {
        "," -> copy(key = "comma")
        "`" -> copy(key = "backtick")
        "&" -> copy(key = "ampersand")
        "+" -> copy(key = "plus")
        "-" -> copy(key = "minus")
        " " -> copy(key = "space")
        else -> this
    }
}

internal data class HerdrBinding(val prefixed: Boolean, val chord: HerdrChord, val action: HerdrAction)
internal data class HerdrKeys(
    val prefix: HerdrChord?, val commands: List<HerdrBinding>, val source: String,
    val unsupported: Set<Pair<Boolean, HerdrChord>>,
) {
    companion object {
        fun parse(json: JSONObject): HerdrKeys? {
            val source = json.optString("source")
            if (source !in setOf("defaults", "config")) return null
            fun JSONObject.chord(): HerdrChord {
                val mods = getJSONArray("mods")
                return HerdrChord(getString("key").also { require(it.isNotEmpty()) },
                    List(mods.length()) { mods.getString(it).also { mod -> require(mod in modifierOrder) } }.toSet())
            }
            val entries = json.getJSONArray("commands")
            val unsupported = json.getJSONArray("unsupported")
            val prefix = if (json.isNull("prefix")) null else json.getJSONObject("prefix").chord()
            return HerdrKeys(prefix, (0 until entries.length()).mapNotNull { index ->
                val entry = entries.getJSONObject(index)
                val action = HerdrAction.entries.find { it.id == entry.getString("command") } ?: return@mapNotNull null
                HerdrBinding(entry.getBoolean("prefix"), entry.chord(), action)
            }, source, List(unsupported.length()) { index ->
                val entry = unsupported.getJSONObject(index)
                entry.getBoolean("prefix") to entry.chord()
            }.toSet())
        }
    }
}

internal sealed interface HerdrEffect {
    data object Pass : HerdrEffect
    data object Wait : HerdrEffect
    data object Cancel : HerdrEffect
    data object Unsupported : HerdrEffect
    data class Send(val chord: String) : HerdrEffect
    data class Run(val action: HerdrAction) : HerdrEffect
}

// The setting gates entry from the keyboard. Tapping the menu explicitly starts a command.
internal fun HerdrKeys?.match(waiting: Boolean, candidates: List<HerdrChord>): HerdrEffect {
    if (waiting && candidates.firstOrNull()?.key == "esc") return HerdrEffect.Cancel
    val unknown = if (waiting) HerdrEffect.Unsupported else HerdrEffect.Pass
    if (this == null) return unknown
    for (input in candidates) {
        val candidate = input.normalized()
        if (waiting && candidate == prefix) return HerdrEffect.Send(candidate.chord)
        val matches = commands.filter { it.prefixed == waiting && it.chord == candidate }.map { it.action }.distinct()
        if ((waiting to candidate) in unsupported || matches.size > 1 || candidate == prefix && matches.isNotEmpty()) return unknown
        if (candidate == prefix) return HerdrEffect.Wait
        matches.singleOrNull()?.let { return HerdrEffect.Run(it) }
    }
    return unknown
}
