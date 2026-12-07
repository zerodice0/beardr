package io.github.zerodice0.beardr

import io.github.zerodice0.beardr.ui.chordCaption
import io.github.zerodice0.beardr.ui.rawNavigation

internal sealed interface TerminalKeyInput {
    data class Chord(val value: String) : TerminalKeyInput
    data class Text(val value: String) : TerminalKeyInput
    data class Notice(val message: String) : TerminalKeyInput
}

internal fun resolveTerminalKey(key: String, raw: String? = null): TerminalKeyInput {
    if (key.substringAfterLast('+') == "clear") {
        val caption = chordCaption(chord("clear", key.split('+').dropLast(1).toSet()))
        return TerminalKeyInput.Notice("$caption 키는 herdr 0.9.5에서 보낼 수 없습니다.")
    }
    return (raw ?: rawNavigation(key))?.let { TerminalKeyInput.Text(it) } ?: TerminalKeyInput.Chord(key)
}

private val modifierOrder = listOf("ctrl", "alt", "shift", "super")
private val navigation = setOf("home", "end", "pageup", "pagedown", "insert", "delete", "clear")
private val latin = Regex("[a-zA-Z]")
private val nonTextCategories = setOf(Character.UNASSIGNED, Character.CONTROL, Character.FORMAT,
    Character.SURROGATE, Character.PRIVATE_USE).map(Byte::toInt).toSet()

private fun singleText(value: String) = value.codePointCount(0, value.length) == 1 &&
    Character.getType(value.codePointAt(0)) !in nonTextCategories

private fun chord(key: String, mods: Set<String>) =
    (modifierOrder.filter { it in mods } + key).joinToString("+")

private fun textKey(text: String): String = when (text) { " " -> "space"; "+" -> "plus"; else -> text }

internal fun softKeyChord(key: String, held: Set<String>, composing: Boolean): String? =
    if (!composing && held.isNotEmpty()) chord(key, held) else null

// Like beforeinput on the web, only a direct input event is eligible, never a
// composition commit, replacement edit, or multi-character text insertion.
internal fun softTextChord(text: String, held: Set<String>, composing: Boolean): String? {
    val key = when (text) {
        "\r", "\n", "\r\n" -> "enter"
        "\t" -> "tab"
        "\u007F" -> "backspace"
        "\u001B" -> "esc"
        else -> if (singleText(text)) textKey(text) else return null
    }
    return softKeyChord(key, held, composing)
}

internal fun physicalClipboardKey(key: String?, held: Set<String>, native: Set<String>): Boolean =
    held.isEmpty() && "alt" !in native && ("ctrl" in native || "super" in native) &&
        (key.equals("v", ignoreCase = true) || ("super" in native && key.equals("c", ignoreCase = true)))

internal fun physicalInputChord(named: String?, text: String?, letter: String?, held: Set<String>, native: Set<String>,
    preedit: String?, altGraph: Boolean): String? {
    if (!preedit.isNullOrEmpty()) return null
    val printable = text != null && singleText(text)
    val key = named ?: when {
        letter != null && (printable && !latin.matches(text.orEmpty()) || !printable && "alt" in native) -> letter
        printable -> textKey(text.orEmpty().lowercase())
        else -> return null
    }
    if (physicalClipboardKey(key, held, native)) return null
    if (altGraph && key !in navigation) return null
    val mods = held + native
    // A physical Shift alone types the layout's character (A or ?).
    if (printable && mods.all { it == "shift" } && held.isEmpty()) return null
    return if (mods.isNotEmpty() || key in navigation) chord(key, mods) else null
}
