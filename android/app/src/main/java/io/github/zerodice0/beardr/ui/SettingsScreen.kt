package io.github.zerodice0.beardr.ui

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.Pane
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

internal enum class KeyProfile(val title: String) {
    PI("pi"), CLAUDE("Claude Code"), CODEX("Codex"), SHELL("셸과 기타");
    companion object { fun forPane(pane: Pane?) = entries.firstOrNull { it.name.equals(pane?.agent, true) } ?: SHELL }
}

internal data class KeyCap(val name: String, val value: String, val latch: Boolean = false)
private val modifiers = listOf("Ctrl", "Alt", "Shift", "Super")
private val arrows = listOf(KeyCap("←", "left"), KeyCap("↓", "down"), KeyCap("↑", "up"), KeyCap("→", "right"))
private val common = modifiers.take(3).map { KeyCap(it, it.lowercase(), latch = true) }
internal fun defaultKeys(profile: KeyProfile): List<KeyCap> {
    val start = listOf(KeyCap("Esc", "esc"), KeyCap("Tab", "tab"), KeyCap("^C", "ctrl+c"))
    return when (profile) {
        KeyProfile.PI -> listOf(start.first(), start.last(), KeyCap("줄바꿈", "shift+enter")) + common + arrows
        KeyProfile.SHELL -> start + common + arrows + KeyCap("Enter", "enter")
        else -> start + KeyCap("⇧Tab", "shift+tab") + common + arrows + KeyCap("Enter", "enter")
    }
}

internal class KeyPreferences(context: Context) {
    private val settings = context.getSharedPreferences("workbench", Context.MODE_PRIVATE)
    val bars = mutableStateMapOf<KeyProfile, List<KeyCap>>()
    var font by mutableIntStateOf(settings.getInt("font", 15).coerceIn(10, 26))
        private set
    var collapsed by mutableStateOf(settings.getBoolean("collapsed", false))
        private set
    var damaged by mutableStateOf(false)
        private set
    init {
        for (profile in KeyProfile.entries) {
            val raw = settings.getString("keys_${profile.name}", null)
            bars[profile] = raw?.let { value ->
                runCatching {
                    val array = JSONArray(value)
                    List(array.length()) { index -> array.getJSONObject(index).let { item ->
                        KeyCap(item.getString("name"), item.getString("value"), item.optBoolean("latch"))
                    } }.also { require(it.all { key -> key.name.isNotBlank() && (key.latch || validChord(key.value)) }) }
                }.getOrElse {
                    settings.edit().putString("backup_${profile.name}", value).apply()
                    damaged = true
                    defaultKeys(profile)
                }
            } ?: defaultKeys(profile)
        }
    }
    fun size(size: Int) { font = size.coerceIn(10, 26); settings.edit().putInt("font", font).apply() }
    fun collapse(value: Boolean) { collapsed = value; settings.edit().putBoolean("collapsed", value).apply() }
    fun save(profile: KeyProfile, entries: List<KeyCap>) {
        bars[profile] = entries
        val json = JSONArray().apply { entries.forEach { put(JSONObject().put("name", it.name).put("value", it.value).put("latch", it.latch)) } }
        settings.edit().putString("keys_${profile.name}", json.toString()).apply()
    }
}

private val specials = linkedMapOf("Esc" to "esc", "Tab" to "tab", "Enter" to "enter", "Space" to "space",
    "⌫" to "backspace", "Delete" to "delete", "Home" to "home", "End" to "end", "PgUp" to "pageup", "PgDn" to "pagedown") +
    arrows.associate { it.name to it.value } + (1..12).associate { "F$it" to "f$it" }
private fun validChord(value: String): Boolean {
    val parts = value.split('+')
    return parts.dropLast(1).all { part -> modifiers.any { it.equals(part, true) } } &&
        (parts.last() in specials.values || parts.last().matches(Regex("[a-z0-9.,/;=_'`\\[\\]\\\\-]")))
}

@Composable
internal fun SettingsScreen(keys: KeyPreferences, pane: Pane?, available: Boolean, consent: CrashConsent,
    changeConsent: (CrashConsent) -> Unit, licenses: () -> Unit, share: () -> Unit, back: () -> Unit,
    notice: @Composable () -> Unit, inlineImages: Boolean, graphicsMessage: String, changeImages: (Boolean) -> Unit) {
    var imageDetails by remember { mutableStateOf(false) }
    var profile by remember(pane) { mutableStateOf(KeyProfile.forPane(pane)) }
    var editor by remember { mutableStateOf(false) }
    Page("설정", back) {
        notice()
        Section("키 바 단축키") {
            Select("프로필", profile.title, KeyProfile.entries.map { it.title }) { name -> profile = KeyProfile.entries.first { it.title == name } }
            Action("키 바 편집") { editor = true }
        }
        Seam()
        Section("터미널") {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Copy("터미널 글꼴 크기", Modifier.weight(1f), color = Ink.dim)
                IconTap("−", "글꼴 작게", enabled = keys.font > 10) { keys.size(keys.font - 1) }
                Copy("${keys.font} px", size = 12, mono = true)
                IconTap("+", "글꼴 크게", enabled = keys.font < 26) { keys.size(keys.font + 1) }
            }
            Action(if (imageDetails) "▾ 인라인 이미지 (실험 기능)" else "▸ 인라인 이미지 (실험 기능)") {
                imageDetails = !imageDetails
            }
            if (imageDetails) {
                Copy("로컬과 허용된 원격 머신에 적용됩니다. 기능을 켤 때뿐 아니라 화면 크기 조절, pane 전환, 재접속 때도 해당 머신의 herdr 데스크톱 화면과 다른 탭의 터미널 크기(행·열과 픽셀)가 바뀔 수 있습니다. 프로그램이 화면을 다시 그리거나 활성 탭 알림이 생략될 수 있습니다. 기능을 꺼도 다른 herdr 앱이 크기를 다시 맞출 때까지 바뀐 터미널 크기가 남을 수 있습니다. 연결할 때 해당 머신의 herdr에서 열린 탭에 선택한 pane이 없으면 이미지가 보이지 않습니다. beardr는 그 탭을 자동으로 열지 않습니다.", size = 12, color = Ink.dim)
                CheckLine("인라인 이미지 표시", inlineImages, changeImages)
                if (graphicsMessage.isNotEmpty()) Copy(graphicsMessage, Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    size = 12, color = Ink.dim)
            }
        }
        Seam()
        Section("크래시 보고") {
            Copy("크래시 보고는 기본적으로 꺼져 있습니다. $CrashExplanation", size = 12, color = Ink.dim)
            if (!available) Copy(NoFirebase, size = 12, color = Ink.dim)
            Action(if (consent == CrashConsent.OFF) "동의하고 앱 크래시 보고 켜기" else "크래시 보고 모두 끄기", enabled = available) {
                changeConsent(if (consent == CrashConsent.OFF) CrashConsent.MANAGED else CrashConsent.OFF)
            }
            Copy(NativeExplanation, size = 12, color = Ink.dim)
            Action(if (consent == CrashConsent.NATIVE) "네이티브 크래시 보고 끄기" else "동의하고 네이티브 크래시 보고 켜기",
                enabled = available && consent != CrashConsent.OFF) {
                changeConsent(if (consent == CrashConsent.NATIVE) CrashConsent.MANAGED else CrashConsent.NATIVE)
            }
        }
        Seam()
        Section("진단") { Action("진단 정보 공유", onClick = share) }
        Seam()
        Action("오픈소스 라이선스", onClick = licenses)
    }
    if (editor) EditKeys(keys, profile) { editor = false }
}

@Composable
private fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Heading(title, 14); content()
    }
}

@Composable
private fun EditKeys(keys: KeyPreferences, profile: KeyProfile, close: () -> Unit) {
    var selected by remember { mutableStateOf("") }
    var letter by remember { mutableStateOf("") }
    var name by remember { mutableStateOf("") }
    var mods by remember { mutableStateOf(emptySet<String>()) }
    val entries = keys.bars[profile].orEmpty()
    val value = specials[selected] ?: letter.trim().lowercase()
    val chord = (modifiers.filter { it in mods }.map { it.lowercase() } + value).joinToString("+")
    Modal(close, width = 560, gutter = 8) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Copy("${profile.title} 키 바 편집", Modifier.weight(1f), size = 14, weight = Strong)
            Action("닫기", onClick = close)
        }
        Seam()
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Copy("변경 사항은 이 기기에 저장됩니다.", size = 12, color = Ink.dim)
            val shape = RoundedCornerShape(8.dp)
            Column(Modifier.fillMaxWidth().background(Ink.screen, shape).border(1.dp, Ink.edge, shape).padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Heading("새 키", 14)
                Copy("수식키", size = 12, color = Ink.dim)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    modifiers.forEach { mod ->
                        val on = mod in mods
                        Tap(Modifier.weight(if (mod == "Super") 4f else 3f), onClick = { mods = if (on) mods - mod else mods + mod }) {
                            Box(Modifier.matchParentSize().background(if (on) Ink.keyPressed else Ink.key, RoundedCornerShape(6.dp))
                                .border(1.dp, if (on) Ink.mint else Ink.edge, RoundedCornerShape(6.dp)))
                            Copy(if (mod == "Super") "Super/Cmd" else mod, size = 11, mono = true, color = if (on) Ink.mint else Ink.dim, lines = 1)
                        }
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Select("특수키", selected.ifEmpty { "특수키 선택" }, listOf("특수키 선택") + specials.keys, Modifier.weight(1f)) {
                        selected = it.takeIf(specials::containsKey).orEmpty(); if (selected.isNotEmpty()) letter = ""
                    }
                    Field("글자 한 개", letter, { letter = it.take(1); if (letter.isNotEmpty()) selected = "" }, Modifier.weight(1f), fill = Ink.bezel)
                }
                Field("버튼 이름 (선택)", name, { name = it.take(40) }, fill = Ink.bezel)
                Copy("버튼 미리보기", size = 12, color = Ink.dim)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
                    Copy(if (value.isEmpty()) "키를 선택하세요" else name.ifBlank { chord }, color = Ink.dim, mono = true)
                    Action("키 추가", primary = true, enabled = validChord(chord)) {
                        keys.save(profile, entries + KeyCap(name.trim().ifEmpty { chord }, chord)); selected = ""; letter = ""; name = ""; mods = emptySet()
                    }
                }
            }
            Heading("등록된 키", 14)
            if (entries.isEmpty()) Copy("등록된 키가 없습니다. 위에서 새 키를 추가하세요.", color = Ink.dim)
            entries.forEachIndexed { i, item ->
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
                    Copy("${i + 1}.", size = 11, mono = true, color = Ink.dim)
                    Column(Modifier.weight(1f)) {
                        var text by remember(i, item) { mutableStateOf(item.name) }
                        Field("", text, { v ->
                            text = v.take(40)
                            if (text.isNotBlank()) keys.save(profile, entries.toMutableList().apply { set(i, item.copy(name = text)) })
                        })
                        Copy(item.value, size = 11, mono = true, color = Ink.mint)
                    }
                    fun move(to: Int) { keys.save(profile, entries.toMutableList().apply { add(to, removeAt(i)) }) }
                    IconTap("↑", "${item.name} 위로", enabled = i > 0) { move(i - 1) }
                    IconTap("↓", "${item.name} 아래로", enabled = i < entries.lastIndex) { move(i + 1) }
                    IconTap("×", "${item.name} 삭제") { keys.save(profile, entries.filterIndexed { index, _ -> index != i }) }
                }
                Seam()
            }
            Action("기본값 복원") { keys.save(profile, defaultKeys(profile)) }
        }
    }
}

@Composable
internal fun LicenseScreen(back: () -> Unit) = Page("오픈소스 라이선스", back) {
    val assets = LocalContext.current.assets
    var files by remember { mutableStateOf(emptyList<String>()) }
    var current by remember { mutableStateOf("") }
    var text by remember { mutableStateOf("") }
    LaunchedEffect(assets) { files = withContext(Dispatchers.IO) { assets.list("licenses").orEmpty().filter { it.endsWith(".txt") || it.endsWith(".md") || it == "LICENSE" }.sorted() } }
    LaunchedEffect(current) {
        text = if (current.isEmpty()) "" else withContext(Dispatchers.IO) {
            runCatching { assets.open("licenses/$current").bufferedReader().use { it.readText() } }.getOrDefault("라이선스를 읽지 못했습니다.")
        }
    }
    if (files.isNotEmpty()) Select("문서", current.ifEmpty { "라이선스 선택" }, files) { current = it }
    if (text.isNotEmpty()) Copy(text, size = 12, color = Ink.dim)
}
