package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import io.github.zerodice0.beardr.TerminalInputView
import io.github.zerodice0.beardr.TerminalPasteGate

private const val PASTE_TITLE = "줄바꿈이 있는 텍스트 붙여넣기"

/** Asks before a pasted text with line breaks reaches the terminal; leaving the screen cancels it. */
@Composable
internal fun PasteConfirm(input: TerminalInputView) {
    val request = input.pasteRequest ?: return
    DisposableEffect(request) { onDispose { input.resolvePaste(request, false) } }
    PasteConfirmDialog(request, { input.resolvePaste(request, false) }) { input.resolvePaste(request, true) }
}

@Composable
private fun PasteConfirmDialog(request: TerminalPasteGate.Request, dismiss: () -> Unit, confirm: () -> Unit) {
    val cancelFocus = remember(request) { FocusRequester() }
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
                .background(Ink.lift).border(1.dp, Ink.edge, shape).padding(20.dp)
                .semantics { contentDescription = PASTE_TITLE; paneTitle = PASTE_TITLE; isTraversalGroup = true }) {
                Copy(PASTE_TITLE, Modifier.semantics { heading() }, size = 18, weight = Strong)
                Spacer(Modifier.height(14.dp))
                Text(keepKoreanWordsTogether("줄바꿈이 포함되어 있어서 붙여넣으면 명령이 바로 실행될 수 있습니다."),
                    color = Ink.dim, style = lettering())
                Spacer(Modifier.height(20.dp))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End)) {
                    Action("취소", Modifier.focusRequester(cancelFocus), onClick = dismiss)
                    Action("붙여넣기", primary = true, onClick = confirm)
                }
            }
        }
        LaunchedEffect(request) { cancelFocus.requestFocus() }
    }
}
