package io.github.zerodice0.beardr.ui

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.HerdrKeys
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.push.PushBlock
import io.github.zerodice0.beardr.push.PushStatus
import io.github.zerodice0.beardr.storage.CredentialCipher
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

internal enum class KeyProfile(val title: String) {
    SHELL("셸과 기타"), PI("pi"), CLAUDE("Claude Code"), CODEX("Codex");
    companion object { fun forPane(pane: Pane?) = entries.firstOrNull { it.name.equals(pane?.agent, true) } ?: SHELL }
}

internal const val HERDR_KEY = "herdr"
internal const val DPAD_KEY = "dpad"
internal data class KeyCap(val name: String, val value: String, val latch: Boolean = false, val action: Boolean = false) {
    val isHerdr get() = value == HERDR_KEY && !latch && !action
    val isDpad get() = value == DPAD_KEY && !latch && !action
}

internal class KeyEditorOrder(private val entries: List<KeyCap>) {
    private val movable: List<Int>
    val displayIndices: List<Int>

    init {
        val (ordinary, fixed) = entries.indices.partition { !entries[it].isDpad }
        movable = ordinary
        displayIndices = ordinary + fixed
    }

    fun canMove(position: Int, delta: Int): Boolean =
        position in movable.indices && position + delta in movable.indices

    fun move(position: Int, delta: Int): List<KeyCap> {
        if (!canMove(position, delta)) return entries
        val from = movable[position]
        val to = movable[position + delta]
        return entries.toMutableList().apply { set(from, entries[to]); set(to, entries[from]) }
    }
}

private val dpad = KeyCap(DPAD_SYMBOL, DPAD_KEY)
private val modifiers = listOf("Ctrl", "Alt", "Shift", "Super")
private val arrows = listOf(KeyCap("←", "left"), KeyCap("↓", "down"), KeyCap("↑", "up"), KeyCap("→", "right"))
private val common = modifiers.take(3).map { KeyCap(it, it.lowercase(), latch = true) }
internal fun defaultKeys(profile: KeyProfile): List<KeyCap> {
    val start = listOf(KeyCap("Esc", "esc"), KeyCap("Tab", "tab"), KeyCap("^C", "ctrl+c"))
    return listOf(KeyCap("herdr", HERDR_KEY)) + when (profile) {
        KeyProfile.PI -> listOf(start.first(), KeyCap("^C", "app.clear", action = true),
            KeyCap("줄바꿈", "tui.input.newLine", action = true)) + common + dpad
        KeyProfile.SHELL -> start + common + dpad + KeyCap("Enter", "enter")
        else -> start + KeyCap("⇧Tab", "shift+tab") + common + arrows + KeyCap("Enter", "enter")
    }
}

internal class KeyPreferences(context: Context) : WorkbenchKeys {
    private val settings = context.getSharedPreferences("workbench", Context.MODE_PRIVATE)
    var interceptHerdr by mutableStateOf(settings.getBoolean("interceptHerdr", false))
        private set
    fun intercept(enabled: Boolean) {
        settings.edit().putBoolean("interceptHerdr", enabled).apply()
        interceptHerdr = enabled
    }
    override val bars = mutableStateMapOf<KeyProfile, List<KeyCap>>()
    override val corners = mutableStateMapOf<KeyProfile, Map<DpadCorner, String?>>()
    override var font by mutableIntStateOf(settings.getInt("font", 15).coerceIn(10, 26))
        private set
    override var collapsed by mutableStateOf(settings.getBoolean("collapsed", false))
        private set
    override var damaged by mutableStateOf(false)
        private set
    init {
        for (profile in KeyProfile.entries) {
            corners[profile] = DpadCorner.entries.associateWith { corner ->
                loadDpadCorner(corner, settings.getString(cornerPref(profile, corner), null))
            }
            val raw = settings.getString("keys_${profile.name}", null)
            bars[profile] = raw?.let { value ->
                runCatching { decodeKeyBar(value, profile) }.getOrElse {
                    settings.edit().putString("backup_${profile.name}", value).apply()
                    damaged = true
                    defaultKeys(profile)
                }
            } ?: defaultKeys(profile)
        }
    }
    fun size(size: Int) { font = size.coerceIn(10, 26); settings.edit().putInt("font", font).apply() }
    override fun collapse(value: Boolean) { collapsed = value; settings.edit().putBoolean("collapsed", value).apply() }
    fun save(profile: KeyProfile, entries: List<KeyCap>) {
        bars[profile] = entries
        settings.edit().putString("keys_${profile.name}", encodeKeyBar(entries)).apply()
    }
    private fun cornerPref(profile: KeyProfile, corner: DpadCorner) = "dpad_${profile.name}_${corner.name}"
    fun saveCorner(profile: KeyProfile, corner: DpadCorner, chord: String?) {
        require(chord == null || chord in dpadCornerKeys)
        corners[profile] = corners[profile].orEmpty() + (corner to chord)
        settings.edit().putString(cornerPref(profile, corner), chord.orEmpty()).apply()
    }
    fun resetProfile(profile: KeyProfile) {
        save(profile, defaultKeys(profile))
        settings.edit().apply { DpadCorner.entries.forEach { remove(cornerPref(profile, it)) } }.apply()
        corners[profile] = DpadCorner.entries.associateWith { it.default }
    }
    fun bindingPath(scope: String): String = settings.getString("bindings:$scope", "").orEmpty()
    fun saveBindingPath(scope: String, path: String) { settings.edit().putString("bindings:$scope", path).apply() }
}

internal fun decodeKeyBar(raw: String, profile: KeyProfile): List<KeyCap> {
    val source = JSONArray(raw)
    return List(source.length()) { index -> source.getJSONObject(index).let { item ->
        KeyCap(item.getString("name"), item.getString("value"), item.optBoolean("latch"), item.optBoolean("action"))
    } }.also { entries ->
        require(entries.count { it.isDpad } <= 1 && entries.count { it.isHerdr } <= 1)
        require(entries.all { key -> key.name.isNotBlank() && when {
            key.isDpad || key.isHerdr -> true
            key.action -> profile == KeyProfile.PI && !key.latch && piActionName.matches(key.value)
            key.latch -> key.value in setOf("ctrl", "alt", "shift")
            else -> validChord(key.value)
        } })
    }
}

internal fun encodeKeyBar(entries: List<KeyCap>): String = JSONArray().apply { entries.forEach {
    put(JSONObject().put("name", it.name).put("value", it.value).put("latch", it.latch).put("action", it.action))
} }.toString()

private const val dpadLabel = "십자키"
private const val clearLabel = "Clear (전송 불가)"
private val specialGroups = linkedMapOf(
    "기본 및 편집" to linkedMapOf("Esc" to "esc", "Tab" to "tab", "Enter" to "enter", "Backspace" to "backspace",
        "Delete" to "delete", "Insert" to "insert", "Space" to "space", "+" to "plus", clearLabel to "clear"),
    "herdr" to linkedMapOf("herdr" to HERDR_KEY),
    "이동" to linkedMapOf(dpadLabel to DPAD_KEY, "↑ 위" to "up", "↓ 아래" to "down", "← 왼쪽" to "left", "→ 오른쪽" to "right",
        "Home" to "home", "End" to "end", "PgUp" to "pageup", "PgDn" to "pagedown"),
    "기능 키" to (1..12).associate { "F$it" to "f$it" },
)
private val specials = specialGroups.values.flatMap { it.entries }.associate { it.key to it.value }
private val specialLabels = specials.entries.associate { it.value to it.key }
private const val emptyCorner = "비움"
private val dpadCornerKeys = specialLabels.keys - DPAD_KEY - HERDR_KEY
private val dpadCornerGroups = specialGroups.mapValues { (_, group) -> group.filterValues { it in dpadCornerKeys }.keys.toList() }
    .filterValues { it.isNotEmpty() }
internal fun loadDpadCorner(corner: DpadCorner, raw: String?): String? = when (raw) {
    "" -> null
    in dpadCornerKeys -> raw
    else -> corner.default
}
internal fun specialKeyLabel(chord: String) = specialLabels[chord] ?: chord
private val modifierTokens = modifiers.map(String::lowercase)
private val asciiKey = Regex("[!-~]")
internal fun validChord(value: String): Boolean {
    val parts = value.split('+')
    val base = parts.last()
    val prefixes = parts.dropLast(1)
    return prefixes.all { it in modifierTokens } && prefixes.distinct().size == prefixes.size &&
        (base in specialLabels && base != "clear" && base != DPAD_KEY && base != HERDR_KEY || base.matches(asciiKey) && base == base.lowercase())
}

internal fun chordFromEditor(special: String, letter: String, mods: Set<String>): String {
    val base = specials[special] ?: when (letter) {
        " " -> "space"
        "+" -> "plus"
        else -> letter.lowercase()
    }
    if (base == DPAD_KEY || base == HERDR_KEY) return base
    val effective = if (special.isEmpty() && letter.singleOrNull() in 'A'..'Z') mods + "Shift" else mods
    return (modifiers.filter { it in effective }.map(String::lowercase) + base).joinToString("+")
}

// Match the web key bar: these names are not accepted by herdr send-keys, but its attach input parses CSI.
internal fun rawNavigation(chord: String): String? {
    val parts = chord.split('+')
    val cursor = when (parts.last()) { "home" -> 'H'; "end" -> 'F'; else -> null }
    val tilde = when (parts.last()) {
        "insert" -> 2; "delete" -> 3; "pageup" -> 5; "pagedown" -> 6; else -> null
    }
    if (cursor == null && tilde == null) return null
    val mods = parts.dropLast(1)
    val bits = listOf("shift", "alt", "ctrl", "super").withIndex()
        .fold(0) { flag, (i, mod) -> if (mod in mods) flag or (1 shl i) else flag }
    val suffix = if (bits == 0) "" else ";${bits + 1}"
    val value = if (cursor == null) "$tilde$suffix~" else "${if (bits == 0) "" else "1$suffix"}$cursor"
    return "\u001B[$value"
}

internal fun chordCaption(chord: String): String {
    val captions = mapOf("plus" to "+", "up" to "↑", "left" to "←", "right" to "→", "down" to "↓", "clear" to "Clear")
    return chord.split('+').joinToString("+") { token ->
        captions[token] ?: specialLabels[token] ?: token.replaceFirstChar(Char::uppercaseChar)
    }
}

@Composable
internal fun SettingsScreen(keys: KeyPreferences, pane: Pane?, available: Boolean, consent: CrashConsent,
    changeConsent: (CrashConsent) -> Unit, licenses: () -> Unit, share: () -> Unit, back: () -> Unit,
    notice: @Composable () -> Unit, inlineImages: Boolean, graphicsMessage: String, changeImages: (Boolean) -> Unit,
    bindings: PiBindings, bindingPath: String, reloadBindings: ((String) -> Unit)?, pushAvailable: Boolean,
    pushPermitted: Boolean, pushStatus: Map<String, PushStatus>, pushHosts: List<HostIdentity>, pushBusy: Boolean,
    changePush: (HostIdentity, Boolean) -> Unit, privacyPolicy: (() -> Unit)?, hostActions: SettingsHostActions? = null,
    herdrKeys: HerdrKeys? = null, herdrAvailable: Boolean = false, readingHerdr: Boolean = false,
    reloadHerdr: (() -> Unit)? = null) {
    var imageDetails by remember { mutableStateOf(false) }
    var profile by remember(pane?.host, pane?.terminal) { mutableStateOf(KeyProfile.forPane(pane)) }
    var editingProfile by remember { mutableStateOf<KeyProfile?>(null) }
    Page("설정", back) {
        notice()
        if (hostActions != null) {
            Section("호스트") { SettingsHostRows(hostActions) }
            Seam()
        }
        Section("herdr 단축키") {
            CheckLine("물리 키보드에서 herdr 단축키 사용", keys.interceptHerdr, keys::intercept)
            val prefix = herdrKeys?.prefix?.chord
            val caption = prefix?.let(::chordCaption)
            Copy(when {
                !herdrAvailable -> "이 연결에서는 herdr 명령을 사용할 수 없습니다. 게이트웨이 버전을 확인하세요."
                readingHerdr -> "호스트의 키 설정을 읽고 있습니다."
                herdrKeys == null -> "호스트의 키 설정을 확인할 수 없습니다. 키 바에서 herdr 버튼을 눌러 명령을 선택하세요."
                caption == null -> "호스트에서 지정한 단축키를 터미널보다 먼저 처리합니다."
                else -> "접두키 $caption 다음에 명령을 누르세요. $caption 자체를 보내려면 두 번 누르세요."
            }, color = Ink.dim, size = 12)
            if (herdrKeys != null) {
                val source = if (herdrKeys.source == "config") "호스트 설정 파일" else "herdr 기본값"
                val shortcuts = herdrKeys.commands.groupBy { it.action }.map { (action, group) ->
                    action.label + ": " + group.joinToString(" / ") {
                        (if (it.prefixed) "접두키 → " else "") + chordCaption(it.chord.chord)
                    }
                }
                Copy((listOf(source) + shortcuts).joinToString("\n"), color = Ink.dim, size = 12)
            }
            if (reloadHerdr != null && !readingHerdr) Action("herdr 키 설정 다시 읽기", onClick = reloadHerdr)
            if (prefix != null && KeyProfile.forPane(pane) == KeyProfile.PI &&
                bindings.conflicts(prefix, pane?.hostPlatform.orEmpty())) {
                Copy("이 설정을 켜면 $caption 키가 pi 단축키와 겹칩니다. pi로 보내려면 두 번 누르세요.",
                    color = Ink.amber, size = 12)
            }
        }
        Seam()
        Section("키 바 단축키") {
            Copy("프로필", color = Ink.dim)
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Select("프로필", profile.title, KeyProfile.entries.map { it.title }, Modifier.weight(1f), showLabel = false) { name ->
                    profile = KeyProfile.entries.first { it.title == name }
                }
                Action("키 바 편집") { editingProfile = profile }
            }
        }
        Seam()
        Section("터미널") {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Copy("터미널 글꼴 크기", Modifier.weight(1f), color = Ink.dim)
                IconTap("−", "터미널 글꼴 줄이기", enabled = keys.font > 10) { keys.size(keys.font - 1) }
                Copy("${keys.font} px", Modifier.clearAndSetSemantics { contentDescription = "터미널 글꼴 크기 ${keys.font} px" },
                    size = 12, mono = true)
                IconTap("+", "터미널 글꼴 키우기", enabled = keys.font < 26) { keys.size(keys.font + 1) }
            }
            Action(if (imageDetails) "▾ 인라인 이미지 (실험 기능)" else "▸ 인라인 이미지 (실험 기능)") {
                imageDetails = !imageDetails
            }
            if (imageDetails) {
                Copy("로컬과 허용된 원격 머신에 적용됩니다. 기능을 켤 때뿐 아니라 화면 크기 조절, pane 전환, 재접속 때도 해당 머신의 herdr 데스크톱 화면과 다른 탭의 터미널 크기(행·열과 픽셀)가 바뀔 수 있습니다. 프로그램이 화면을 다시 그리거나 활성 탭 알림이 생략될 수 있습니다. 기능을 꺼도 다른 herdr 앱이 크기를 다시 맞출 때까지 바뀐 터미널 크기가 남을 수 있습니다. 인라인 이미지 설정과 관계없이, pane에 연결하거나 입력권을 얻으면 herdr에서 그 pane이 있는 탭에 포커스를 맞춥니다. 자동으로 포커스를 옮기지 못하면 해당 탭을 herdr에서 직접 열어 주세요.", size = 12, color = Ink.dim)
                CheckLine("인라인 이미지 표시", inlineImages, changeImages)
                if (graphicsMessage.isNotEmpty()) Copy(graphicsMessage, Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    size = 12, color = Ink.dim)
            }
        }
        Seam()
        Section("알림") {
            when {
                !pushAvailable -> Copy("이 빌드에는 푸시가 없습니다.", size = 12, color = Ink.dim)
                pushHosts.isEmpty() -> Copy("호스트를 먼저 연결하세요.", size = 12, color = Ink.dim)
                else -> for (host in pushHosts) {
                    val status = pushStatus[CredentialCipher.id(host)]
                    Copy(host.origin, size = 12, color = Ink.dim)
                    Action(if (status == null) "알림 켜기" else "알림 끄기", enabled = !pushBusy) {
                        changePush(host, status == null)
                    }
                    val message = when {
                        status?.block != null -> status.block.guidance()
                        !pushPermitted -> "알림을 받으려면 Android 설정에서 beardr 알림을 허용하세요."
                        status == null -> "이 앱에서 알림을 껐습니다."
                        status.limited -> "중계 등록 한도에 도달했습니다. ${pushRetryTime(status.retryAt)} 이후 다시 시도합니다."
                        status.retryAt > 0 -> "알림 상태를 확인하지 못했습니다. ${pushRetryTime(status.retryAt)} 이후 다시 시도합니다."
                        status.linked && status.sendRetryAt?.let { it > System.currentTimeMillis() / 1000 } == true ->
                            "알림 발신이 잠시 멈췄습니다. ${pushRetryTime(status.sendRetryAt)} 이후 다시 보냅니다."
                        status.linked -> "알림을 켰습니다."
                        else -> "알림을 준비하고 있습니다."
                    }
                    Copy(message, Modifier.semantics { liveRegion = LiveRegionMode.Polite }, size = 12, color = Ink.dim)
                }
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
        if (privacyPolicy != null) {
            Seam()
            Action("개인정보처리방침", onClick = privacyPolicy)
        }
    }
    editingProfile?.let { EditKeys(keys, it, bindingPath, bindings, reloadBindings) { editingProfile = null } }
}

private fun PushBlock.guidance() = when (this) {
    PushBlock.RELAY_UNAVAILABLE -> "게이트웨이에 푸시 중계가 설정되지 않았습니다. 호스트 설정을 확인하세요."
    PushBlock.DEVICE_REVOKED -> "기기 등록이 해지되었거나 만료되었습니다. 호스트와 다시 페어링하세요."
    PushBlock.UNSUPPORTED -> "이 게이트웨이는 앱 알림을 지원하지 않습니다. 게이트웨이와 앱을 업데이트하세요."
} + if (this == PushBlock.DEVICE_REVOKED) "" else " 문제를 해결한 뒤 알림을 껐다가 켜세요."

private fun pushRetryTime(seconds: Long) = DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(seconds * 1000))

@Composable
private fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Heading(title, 14); content()
    }
}

@Composable
internal fun EditKeys(keys: KeyPreferences, profile: KeyProfile, bindingPath: String = "", bindings: PiBindings = PiBindings(),
    reloadBindings: ((String) -> Unit)? = null, close: () -> Unit) {
    val chordKind = "키 또는 조합"
    val latchKind = "수식키 고정"
    val actionKind = "pi 동작"
    var kind by remember { mutableStateOf(chordKind) }
    var latch by remember { mutableStateOf(modifiers.first()) }
    var attempted by remember { mutableStateOf(false) }
    var selected by remember { mutableStateOf("") }
    var letter by remember { mutableStateOf("") }
    var name by remember { mutableStateOf("") }
    var action by remember { mutableStateOf("") }
    var path by remember(bindingPath) { mutableStateOf(bindingPath) }
    var mods by remember { mutableStateOf(emptySet<String>()) }
    val entries = keys.bars[profile].orEmpty()
    val chord = chordFromEditor(selected, letter, mods)
    val specialButton = chord == DPAD_KEY || chord == HERDR_KEY
    val duplicateButton = specialButton && entries.any { it.value == chord && (it.isHerdr || it.isDpad) }
    val valid = if (specialButton) !duplicateButton else validChord(chord)
    val hasKey = selected.isNotEmpty() || letter.isNotEmpty()
    val caption = if (chord == HERDR_KEY) "herdr" else if (specialButton) DPAD_SYMBOL else if (hasKey) chordCaption(chord) else "키를 선택하세요"
    Modal(close, width = 560, gutter = 8, padding = 12) {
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
                Heading(dpadLabel, 14)
                val corners = keys.corners[profile].orEmpty()
                DpadCorner.entries.chunked(2).forEach { row ->
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        row.forEach { corner ->
                            Select(corner.label, corners[corner]?.let(::specialKeyLabel) ?: emptyCorner, listOf(emptyCorner),
                                Modifier.weight(1f), groups = dpadCornerGroups) { label ->
                                keys.saveCorner(profile, corner, specials[label])
                            }
                        }
                        if (row.size == 1) Spacer(Modifier.weight(1f))
                    }
                }
            }
            Column(Modifier.fillMaxWidth().background(Ink.screen, shape).border(1.dp, Ink.edge, shape).padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Heading("새 키", 14)
                    val kinds = listOf(chordKind, latchKind) + if (profile == KeyProfile.PI) listOf(actionKind) else emptyList()
                    Select("버튼 종류", kind, kinds, Modifier.weight(1f), showLabel = false) { kind = it; attempted = false }
                }
                if (kind == chordKind) {
                    Copy("수식키", size = 12, color = Ink.dim)
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                        modifiers.forEach { mod ->
                            val on = mod in mods
                            Tap(Modifier.weight(if (mod == "Super") 4f else 3f), enabled = !specialButton,
                                onClick = { mods = if (on) mods - mod else mods + mod }) {
                                Box(Modifier.matchParentSize().background(if (on) Ink.keyPressed else Ink.key, RoundedCornerShape(6.dp))
                                    .border(1.dp, if (on) Ink.mint else Ink.edge, RoundedCornerShape(6.dp)))
                                Copy(if (mod == "Super") "Super/Cmd" else mod, size = 11, mono = true, color = if (on) Ink.mint else Ink.dim, lines = 1)
                            }
                        }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Select("특수키", selected.ifEmpty { "특수키 선택" }, listOf("특수키 선택"), Modifier.weight(1f),
                            groups = specialGroups.mapValues { it.value.keys.toList() }) {
                            attempted = false
                            selected = it.takeIf(specials::containsKey).orEmpty(); if (selected.isNotEmpty()) letter = ""
                            if (selected == dpadLabel || selected == HERDR_KEY) mods = emptySet()
                        }
                        Field("글자 한 개", letter, { letter = it.take(2); attempted = false; if (letter.isNotEmpty()) selected = "" },
                            Modifier.weight(1f), error = attempted && !valid && letter.isNotEmpty(), fill = Ink.bezel,
                            keyboard = KeyboardOptions(autoCorrectEnabled = false), placeholder = "예: t, 1, +")
                    }
                    Copy(when {
                        duplicateButton && chord == HERDR_KEY -> "herdr 버튼은 하나만 추가할 수 있습니다."
                        duplicateButton -> "십자키는 하나만 추가할 수 있습니다."
                        attempted && !valid -> "특수키를 고르거나 영문 글자·숫자·기호 한 개를 입력하세요."
                        else -> "특수키를 고르거나 글자·숫자·기호 한 개를 입력하세요."
                    }, size = 12, color = if (duplicateButton || attempted && !valid) Ink.amber else Ink.dim)
                } else if (kind == latchKind) {
                    Select("수식키", latch, modifiers.take(3)) { latch = it }
                } else {
                    Field("pi 동작 이름", action, { action = it; attempted = false }, fill = Ink.bezel,
                        error = attempted && !piActionName.matches(action.trim()), placeholder = "예: app.thinking.cycle",
                        keyboard = KeyboardOptions(autoCorrectEnabled = false))
                    val matches = (piDefaults.keys + bindings.actions.keys).filter { it.startsWith(action.trim(), ignoreCase = true) }
                    if (matches.isNotEmpty()) Select("pi 동작 목록", "pi 동작 선택", matches) { action = it; attempted = false }
                    if (attempted && !piActionName.matches(action.trim())) Copy("pi 동작 이름을 입력하세요.", size = 12, color = Ink.amber)
                }
                Field("버튼 이름 (선택)", name, { name = it.take(40) }, fill = Ink.bezel,
                    placeholder = "비워 두면 키 이름을 씁니다")
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        if (kind == chordKind) {
                            Copy("버튼 미리보기", size = 12, color = Ink.dim)
                            val cap = RoundedCornerShape(6.dp)
                            val label = if (hasKey && name.isNotBlank()) name.trim() else caption
                            Column(Modifier.heightIn(min = 44.dp).background(if (hasKey && !valid) Ink.screen else Ink.key, cap)
                                .border(1.dp, Ink.edge, cap).padding(horizontal = 8.dp, vertical = 4.dp),
                                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                                Copy(label, lines = 1, color = if (hasKey && !valid) Ink.faint else Ink.glyph)
                                if (hasKey && (!valid || label != caption)) Copy(if (valid) caption else "보낼 수 없음",
                                    size = 11, color = Ink.dim, mono = true)
                            }
                        }
                    }
                    Action("키 추가", primary = true, enabled = kind != chordKind || !duplicateButton) {
                        val custom = name.trim()
                        val entry = when (kind) {
                            latchKind -> KeyCap(custom.ifEmpty { latch }, latch.lowercase(), latch = true)
                            actionKind -> action.trim().takeIf(piActionName::matches)?.let { KeyCap(custom.ifEmpty { it }, it, action = true) }
                            else -> if (valid) KeyCap(custom.ifEmpty { caption }, chord) else null
                        }
                        if (entry == null) attempted = true
                        else {
                            keys.save(profile, entries + entry)
                            selected = ""; letter = ""; name = ""; action = ""; mods = emptySet(); attempted = false
                        }
                    }
                }
            }
            Heading("등록된 키", 14)
            if (entries.isEmpty()) Copy("등록된 키가 없습니다. 위에서 새 키를 추가하세요.", color = Ink.dim)
            val order = KeyEditorOrder(entries)
            order.displayIndices.forEachIndexed { position, i ->
                val item = entries[i]
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (!item.isDpad) Copy("${position + 1}.", size = 11, mono = true, color = Ink.dim)
                    Column(Modifier.weight(1f)) {
                        var text by remember(i, item) { mutableStateOf(item.name) }
                        Field("", text, { v ->
                            text = v.take(40)
                            if (text.isNotBlank()) keys.save(profile, entries.toMutableList().apply { set(i, item.copy(name = text)) })
                        })
                        Copy(if (item.isDpad) "$dpadLabel · 첨부 버튼 왼쪽에 고정" else item.value, size = 11,
                            mono = !item.isDpad, color = Ink.mint)
                    }
                    if (!item.isDpad) {
                        IconTap("↑", "${item.name} 위로", enabled = order.canMove(position, -1), framed = true) {
                            keys.save(profile, order.move(position, -1))
                        }
                        IconTap("↓", "${item.name} 아래로", enabled = order.canMove(position, 1), framed = true) {
                            keys.save(profile, order.move(position, 1))
                        }
                    }
                    Action("삭제", label = "${item.name} 삭제") { keys.save(profile, entries.filterIndexed { index, _ -> index != i }) }
                }
                Seam()
            }
            if (profile == KeyProfile.PI && reloadBindings != null) {
                Heading("호스트의 pi 키 설정", 14)
                Field("keybindings.json 경로", path, { path = it }, fill = Ink.bezel,
                    placeholder = "~/.pi/agent/keybindings.json", keyboard = KeyboardOptions(autoCorrectEnabled = false))
                Action("키 설정 다시 읽기", enabled = !bindings.loading) { reloadBindings(path.trim()) }
                if (bindings.status.isNotEmpty()) Copy(bindings.status, Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    size = 12, color = if (bindings.error == null) Ink.dim else Ink.amber)
                Seam()
            }
            Action("기본값으로 되돌리기") { keys.resetProfile(profile) }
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
