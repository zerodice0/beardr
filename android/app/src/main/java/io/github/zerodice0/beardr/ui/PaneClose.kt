package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.HerdrAction
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import io.github.zerodice0.beardr.connection.Pane
import kotlinx.coroutines.CancellationException

internal val Pane.program get() = programName(emptyMap())
internal fun Pane.programName(programs: Map<String, String>) = display(agent).ifEmpty {
    display(programs[terminal].orEmpty(), limit = 48).ifEmpty { "프로그램" }
}

internal typealias ClosePreview = suspend (Pane, List<String>?) -> Map<String, String>

// Android can break between Hangul syllables. Keep warning words intact on older releases too.
private const val WordJoiner = "\u2060"
private val betweenHangulSyllables = Regex("(?<=[가-힣])(?=[가-힣])")
internal fun keepKoreanWordsTogether(text: String): String = text.replace(betweenHangulSyllables, WordJoiner)

internal enum class CloseKind(val action: String, val title: String) {
    PANE("pane 닫기", "pane을 닫을까요?"),
    TAB("탭 닫기", "탭을 닫을까요?"),
}

internal data class CloseTarget(val kind: CloseKind, val pane: Pane, val members: List<Pane>) {
    val name get() = if (kind == CloseKind.PANE) pane.name else pane.tabName.ifEmpty { "이름 없는 탭" }
    val path get() = listOf(display(pane.machine), pane.place, if (kind == CloseKind.PANE) pane.tabName else "")
        .filter(String::isNotBlank).joinToString(" › ")
    val warningPrefix get() = if (kind == CloseKind.TAB) "이 탭의 " else "이 pane에서 실행 중인 "
    fun warningEmphasis(programs: Map<String, String>) = if (kind == CloseKind.TAB) "pane ${members.size}개" else pane.programName(programs)
    val warningSuffix get() = when {
        kind == CloseKind.PANE -> "도 함께 종료됩니다."
        members.size == 1 -> "가 닫히고, 안에서 실행 중인 프로그램도 종료됩니다."
        else -> "가 모두 닫히고, 안에서 실행 중인 프로그램도 종료됩니다."
    }
    fun warning(programs: Map<String, String> = emptyMap()) = warningPrefix + warningEmphasis(programs) + warningSuffix
}

internal fun closeTarget(kind: CloseKind, pane: Pane, panes: List<Pane>): CloseTarget? {
    val current = panes.firstOrNull { it.identity == pane.identity && it.id == pane.id && it.selectable } ?: return null
    if (kind == CloseKind.TAB && current.tabId.isBlank()) return null
    val members = if (kind == CloseKind.PANE) listOf(current) else panes.filter { it.host == current.host && it.tabId == current.tabId }
    return CloseTarget(kind, current, members)
}

private fun CloseTarget.matches(other: CloseTarget): Boolean = pane.tabId == other.pane.tabId && path == other.path && name == other.name &&
    members.map { Triple(it.id, it.terminal, it.program) }.toSet() == other.members.map { Triple(it.id, it.terminal, it.program) }.toSet()

internal fun CloseTarget.stillMatches(panes: List<Pane>): Boolean = closeTarget(kind, pane, panes)?.let(::matches) == true

@Composable
private fun closePrograms(target: CloseTarget, preview: ClosePreview?): Map<String, String> {
    val terminals = if (target.kind == CloseKind.TAB) target.members.map { it.terminal }.distinct().sorted() else null
    val subject = if (terminals == null) target.pane.id else target.pane.tabId
    val key = Triple(target.pane.identity, subject, terminals)
    val load = preview?.takeIf { target.members.any { display(it.agent).isEmpty() } }
    // Reset between targets, but do not redo a lookup when the pane poll only changes status or summary.
    var programs by remember(key, load) { mutableStateOf(emptyMap<String, String>()) }
    LaunchedEffect(key, load) {
        if (load != null) programs = try {
            load(target.pane, terminals)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            emptyMap()
        }
    }
    return programs
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PaneCloseSheet(pane: CloseTarget, tab: CloseTarget?, preview: ClosePreview?, dismiss: () -> Unit,
    closingAllowed: Boolean = true, command: ((HerdrAction) -> Unit)? = null, confirm: (CloseTarget) -> Unit) {
    val program = pane.pane.programName(closePrograms(pane, preview))
    val state = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val title = if (command == null) "pane 닫기 메뉴" else "pane 메뉴"
    ModalBottomSheet(onDismissRequest = dismiss, sheetState = state, containerColor = Ink.lift, scrimColor = Ink.curtain,
        tonalElevation = 0.dp, shape = RoundedCornerShape(topStart = 14.dp, topEnd = 14.dp),
        dragHandle = {
            Box(Modifier.padding(top = 10.dp, bottom = 10.dp).size(36.dp, 4.dp)
                .background(Ink.edge, RoundedCornerShape(2.dp)))
        }) {
        val view = LocalView.current
        SideEffect {
            // The sheet stays dark when the system uses a light theme.
            (view.parent as? DialogWindowProvider)?.window?.let { window ->
                WindowCompat.getInsetsController(window, window.decorView).apply {
                    isAppearanceLightStatusBars = false
                    isAppearanceLightNavigationBars = false
                }
            }
        }
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 12.dp, end = 12.dp, bottom = 16.dp)
            .semantics { contentDescription = title; isTraversalGroup = true }) {
            Column(Modifier.padding(start = 10.dp, end = 10.dp, bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Copy(pane.name, Modifier.semantics { heading() }, size = 14, weight = Strong)
                Copy("${pane.path} · $program", size = 12, color = Ink.dim)
            }
            Seam()
            Spacer(Modifier.height(6.dp))
            if (command != null) {
                CloseSheetAction("＋", "새 탭", "같은 워크스페이스") { command(HerdrAction.NEW_TAB) }
                CloseSheetAction("→", "오른쪽 분할", "현재 탭") { command(HerdrAction.SPLIT_RIGHT) }
                CloseSheetAction("↓", "아래로 분할", "현재 탭") { command(HerdrAction.SPLIT_DOWN) }
                Seam()
            }
            if (closingAllowed) {
                CloseSheetAction("×", pane.kind.action, "$program 종료") { confirm(pane) }
                if (tab != null) CloseSheetAction("▤", tab.kind.action, "${tab.name} · pane ${tab.members.size}개") { confirm(tab) }
            }
            Spacer(Modifier.height(6.dp))
            Action("취소", Modifier.fillMaxWidth(), onClick = dismiss)
        }
    }
}

@Composable
private fun CloseSheetAction(icon: String, title: String, detail: String, action: () -> Unit) {
    Tap(Modifier.fillMaxWidth(), label = "$title, $detail", onClick = action) { pressed ->
        Row(Modifier.fillMaxWidth().background(if (pressed) Ink.keyPressed else Ink.lift, RoundedCornerShape(6.dp))
            .padding(horizontal = 10.dp, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Copy(icon, Modifier.width(20.dp), size = 18, color = Ink.dim)
            Copy(title, Modifier.weight(1f), size = 14)
            Copy(detail, Modifier.weight(1f), size = 12, color = Ink.dim, lines = 2, textAlign = TextAlign.End)
        }
    }
}

@Composable
internal fun PaneCloseDialog(target: CloseTarget, preview: ClosePreview?, dismiss: () -> Unit, confirm: () -> Unit) {
    val programs = closePrograms(target, preview)
    val cancelFocus = remember { FocusRequester() }
    Dialog(dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        val view = LocalView.current
        SideEffect {
            (view.parent as? DialogWindowProvider)?.window?.apply {
                setDimAmount(.78f)
                decorView.filterTouchesWhenObscured = true
            }
        }
        val shape = RoundedCornerShape(14.dp)
        Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
            Column(Modifier.widthIn(max = 360.dp).fillMaxWidth().clip(shape)
                .background(Ink.lift).border(1.dp, Ink.edge, shape)
                .verticalScroll(rememberScrollState()).padding(20.dp)
                .semantics { contentDescription = target.kind.title; paneTitle = target.kind.title; isTraversalGroup = true }) {
                Copy(target.kind.title, Modifier.semantics { heading() }, size = 18, weight = Strong)
                Spacer(Modifier.height(14.dp))
                Column(Modifier.fillMaxWidth().background(Ink.bezel, RoundedCornerShape(8.dp))
                    .border(1.dp, Ink.seam, RoundedCornerShape(8.dp)).padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Copy(target.name, size = 14, weight = Strong)
                    Copy(target.path, size = 12, color = Ink.faint)
                    if (target.kind == CloseKind.TAB) {
                        Spacer(Modifier.height(4.dp))
                        Seam()
                        Spacer(Modifier.height(4.dp))
                        for (member in target.members) {
                            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                                Copy(member.name, Modifier.weight(1f), color = Ink.dim)
                                Copy(member.programName(programs), Modifier.weight(1f), size = 12, mono = true, color = Ink.dim,
                                    textAlign = TextAlign.End)
                            }
                        }
                    }
                }
                Spacer(Modifier.height(14.dp))
                Text(buildAnnotatedString {
                    append(keepKoreanWordsTogether(target.warningPrefix))
                    withStyle(SpanStyle(color = Ink.glyph, fontWeight = Strong)) {
                        append(keepKoreanWordsTogether(target.warningEmphasis(programs)))
                    }
                    append(WordJoiner)
                    append(keepKoreanWordsTogether(target.warningSuffix))
                }, Modifier.clearAndSetSemantics { text = AnnotatedString(target.warning(programs)) }, color = Ink.dim, style = lettering())
                Spacer(Modifier.height(14.dp))
                Copy("되돌릴 수 없습니다.")
                Spacer(Modifier.height(20.dp))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End)) {
                    Action("취소", Modifier.focusRequester(cancelFocus), onClick = dismiss)
                    Tap(onClick = confirm) { pressed ->
                        val buttonShape = RoundedCornerShape(8.dp)
                        Box(Modifier.matchParentSize().background(Ink.danger.copy(alpha = if (pressed) .18f else .08f), buttonShape)
                            .border(1.dp, Ink.danger.copy(alpha = .45f), buttonShape))
                        Copy(target.kind.action, Modifier.padding(horizontal = 16.dp, vertical = 8.dp), color = Ink.danger, weight = Strong)
                    }
                }
            }
        }
        LaunchedEffect(Unit) { cancelFocus.requestFocus() }
    }
}
