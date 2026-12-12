package io.github.zerodice0.beardr.ui

import org.json.JSONArray
import org.json.JSONObject

// Keep these documented pi defaults in sync with frontend/src/keybar-model.ts.
internal val piDefaults = mapOf(
    "tui.editor.cursorUp" to "up", "tui.editor.cursorDown" to "down",
    "tui.editor.historyPrevious" to null, "tui.editor.historyNext" to null,
    "tui.editor.cursorLeft" to "left", "tui.editor.cursorRight" to "right",
    "tui.editor.cursorWordLeft" to "alt+left", "tui.editor.cursorWordRight" to "alt+right",
    "tui.editor.cursorLineStart" to "home", "tui.editor.cursorLineEnd" to "end",
    "tui.editor.jumpForward" to "ctrl+]", "tui.editor.jumpBackward" to "ctrl+alt+]",
    "tui.editor.pageUp" to "pageUp", "tui.editor.pageDown" to "pageDown",
    "tui.editor.deleteCharBackward" to "backspace", "tui.editor.deleteCharForward" to "delete",
    "tui.editor.deleteWordBackward" to "ctrl+w", "tui.editor.deleteWordForward" to "alt+d",
    "tui.editor.deleteToLineStart" to "ctrl+u", "tui.editor.deleteToLineEnd" to "ctrl+k",
    "tui.editor.yank" to "ctrl+y", "tui.editor.yankPop" to "alt+y",
    "tui.editor.undo" to "ctrl+-", "tui.input.newLine" to "shift+enter",
    "tui.input.submit" to "enter", "tui.input.tab" to "tab",
    "tui.input.copy" to "ctrl+c", "tui.select.up" to "up",
    "tui.select.down" to "down", "tui.select.pageUp" to "pageUp",
    "tui.select.pageDown" to "pageDown", "tui.select.confirm" to "enter",
    "tui.select.cancel" to "escape", "tui.altScreen.pageUp" to "pageUp",
    "tui.altScreen.pageDown" to "pageDown", "tui.altScreen.halfPageUp" to null,
    "tui.altScreen.halfPageDown" to null, "tui.altScreen.lineUp" to null,
    "tui.altScreen.lineDown" to null, "tui.altScreen.previousPrompt" to "ctrl+shift+up",
    "tui.altScreen.nextPrompt" to "ctrl+shift+down", "tui.altScreen.search" to "ctrl+shift+f",
    "tui.altScreen.searchNext" to "enter", "tui.altScreen.searchPrevious" to "shift+enter",
    "tui.altScreen.searchClose" to "escape", "tui.altScreen.top" to "ctrl+home",
    "tui.altScreen.bottom" to "ctrl+end", "app.interrupt" to "escape",
    "app.clear" to "ctrl+c", "app.exit" to "ctrl+d",
    "app.suspend" to "ctrl+z", "app.editor.external" to "ctrl+g",
    "app.clipboard.pasteImage" to "ctrl+v", "app.session.new" to null,
    "app.session.tree" to null, "app.session.fork" to null,
    "app.session.resume" to null, "app.session.togglePath" to "ctrl+p",
    "app.session.toggleSort" to "ctrl+s", "app.session.toggleNamedFilter" to "ctrl+n",
    "app.session.rename" to "ctrl+r", "app.session.delete" to "ctrl+d",
    "app.session.deleteNoninvasive" to "ctrl+backspace", "app.model.select" to "ctrl+l",
    "app.model.cycleForward" to "ctrl+p", "app.model.cycleBackward" to "shift+ctrl+p",
    "app.models.save" to "ctrl+s", "app.thinking.cycle" to "shift+tab",
    "app.thinking.save" to "ctrl+s", "app.thinking.toggle" to "ctrl+t",
    "app.tools.expand" to "ctrl+o", "app.message.copy" to "ctrl+x",
    "app.message.followUp" to "alt+enter", "app.message.dequeue" to "alt+up",
    "app.tree.foldOrUp" to "ctrl+left", "app.tree.unfoldOrDown" to "ctrl+right",
    "app.tree.editLabel" to "shift+l", "app.tree.toggleLabelTimestamp" to "shift+t",
    "app.tree.filter.default" to "ctrl+d", "app.tree.filter.noTools" to "ctrl+t",
    "app.tree.filter.userOnly" to "ctrl+u", "app.tree.filter.labeledOnly" to "ctrl+l",
    "app.tree.filter.all" to "ctrl+a", "app.tree.filter.cycleForward" to "ctrl+o",
    "app.tree.filter.cycleBackward" to "shift+ctrl+o", "app.models.enableAll" to "ctrl+a",
    "app.models.clearAll" to "ctrl+x", "app.models.toggleProvider" to "ctrl+p",
    "app.models.reorderUp" to "alt+up", "app.models.reorderDown" to "alt+down",
)

private val wslDefaults = mapOf(
    "tui.editor.undo" to "alt+z", "tui.altScreen.previousPrompt" to "ctrl+up",
    "tui.altScreen.nextPrompt" to "ctrl+down", "tui.altScreen.search" to "ctrl+f",
    "app.clipboard.pasteImage" to "alt+v", "app.model.cycleBackward" to "alt+p",
    "app.message.followUp" to "ctrl+q", "app.message.dequeue" to "alt+q",
)

internal val piActionName = Regex("[A-Za-z0-9_.-]+")
internal data class PiBindings(
    val actions: Map<String, List<String>> = emptyMap(),
    val loading: Boolean = false,
    val error: String? = null,
    val status: String = "",
) {
    fun chord(action: String, platform: String): String? {
        if (loading || error != null) return null
        val input = if (action in actions) actions[action]?.firstOrNull()
            else (if (platform == "wsl") wslDefaults[action] else null) ?: piDefaults[action]
        return input?.let(::normalizeBinding)
    }

    fun conflicts(chord: String, platform: String): Boolean = (piDefaults.keys + actions.keys).any { action ->
        actions[action]?.any { normalizeBinding(it) == chord } ?: (this.chord(action, platform) == chord)
    }

    fun unavailable(action: String): String = when {
        loading -> "호스트의 pi 키 설정을 읽는 중입니다."
        error != null -> error
        actions[action]?.isEmpty() == true -> "호스트 키 설정에서 이 동작을 빈 목록으로 껐습니다."
        action in actions -> "호스트 키 설정에서 이 동작에 지정한 키를 보낼 수 없습니다."
        else -> "이 pi 동작에 지정된 키가 없습니다."
    }
}

internal fun parsePiBindings(contents: String?): Map<String, List<String>> {
    if (contents == null) return emptyMap()
    val objectValue = JSONObject(contents)
    return objectValue.keys().asSequence().filterNot { it == "\$schema" }.associateWith { action ->
        when (val value = objectValue.get(action)) {
            is String -> listOf(value)
            is JSONArray -> List(value.length()) { index -> value.get(index) as? String ?: error("Invalid key binding") }
            else -> error("Invalid key binding")
        }
    }
}

private fun normalizeBinding(input: String): String? {
    val token = if (input == " ") "space" else input.trim()
    val parts = when {
        token == "+" -> listOf("plus")
        token.endsWith("++") -> token.dropLast(2).split('+') + "plus"
        else -> token.split('+')
    }
    val mods = mutableSetOf<String>()
    for (part in parts.dropLast(1)) {
        val mod = when (val value = part.trim().lowercase()) {
            "control" -> "ctrl"
            "option", "opt" -> "alt"
            "cmd", "command", "meta", "win" -> "super"
            "ctrl", "alt", "shift", "super" -> value
            else -> return null
        }
        if (!mods.add(mod)) return null
    }
    val base = parts.last().trim()
    if (base.singleOrNull() in 'A'..'Z') mods += "shift"
    val key = when (val lower = base.lowercase()) {
        "escape" -> "esc"
        "return" -> "enter"
        "bs" -> "backspace"
        "arrowup", "arrowdown", "arrowleft", "arrowright" -> lower.removePrefix("arrow")
        else -> lower
    }
    val chord = (listOf("ctrl", "alt", "shift", "super").filter { it in mods } + key).joinToString("+")
    return chord.takeIf(::validChord)
}
