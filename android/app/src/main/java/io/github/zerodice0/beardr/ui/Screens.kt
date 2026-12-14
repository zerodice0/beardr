package io.github.zerodice0.beardr.ui

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.R
import io.github.zerodice0.beardr.connection.LAN_ANDROID_VERSION_GUIDANCE
import io.github.zerodice0.beardr.connection.supportsLan
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pairing
import io.github.zerodice0.beardr.connection.PairingInput
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage

internal const val ExternalWarning = "외부에서 받은 주소입니다. PC의 herdr에서 beardr: Phone setup에 표시된 주소와 같을 때만 계속하세요."

@Composable
internal fun Entry(title: String, content: @Composable ColumnScope.() -> Unit) {
    BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        val top = (maxHeight * .14f).coerceIn(32.dp, 120.dp)
        Column(Modifier.fillMaxHeight().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp)
            .widthIn(max = 352.dp).fillMaxWidth().padding(top = top, bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Mark(muted = true)
            Spacer(Modifier.height(12.dp)); Heading(title); content()
        }
    }
}

@Composable
internal fun Page(title: String, back: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconTap("←", "$title 화면에서 돌아가기", action = back); Heading(title)
        }
        Seam()
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
            Column(Modifier.fillMaxHeight().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp)
                .widthIn(max = 576.dp).fillMaxWidth().padding(vertical = 18.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp), content = content)
        }
    }
}

@Composable
internal fun Notice(code: String, guidance: String) {
    Column(Modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite }) {
        Copy(guidance, size = 12, color = Ink.amber)
        Copy(code.lowercase(), size = 11, color = Ink.amber, mono = true)
    }
}

@Composable
internal fun HostList(hosts: List<HostIdentity>, connect: (HostIdentity) -> Unit, manage: (HostIdentity) -> Unit,
    add: () -> Unit, settings: () -> Unit, notice: @Composable () -> Unit,
    openOverview: (() -> Unit)? = null) = Entry("호스트 목록") {
    notice()
    hosts.forEach { host ->
        Row(verticalAlignment = Alignment.CenterVertically) {
            Tap(Modifier.weight(1f), onClick = { connect(host) }) { pressed ->
                Column(Modifier.fillMaxWidth().background(if (pressed) Ink.key else Color.Transparent, RoundedCornerShape(8.dp))
                    .padding(vertical = 5.dp, horizontal = 8.dp)) {
                    Copy(host.name, weight = FontWeight.SemiBold, lines = 1)
                    Copy(host.origin, size = 12, color = Ink.dim, mono = true, lines = 1)
                }
            }
            IconTap("⋯", "호스트 관리: ${host.origin}") { manage(host) }
        }
        Seam()
    }
    if (openOverview != null && hosts.isNotEmpty()) Action("에이전트 모아보기", Modifier.fillMaxWidth(), onClick = openOverview)
    Action("호스트 추가", Modifier.fillMaxWidth(), primary = true, onClick = add)
    Action("설정", Modifier.fillMaxWidth(), onClick = settings)
}

@Composable
internal fun HostAdd(first: Boolean, prefill: HostIdentity?, scan: () -> Unit, manual: () -> Unit,
    help: () -> Unit, demo: () -> Unit, back: () -> Unit, privacyPolicy: (() -> Unit)?, notice: @Composable () -> Unit) {
    val body: @Composable ColumnScope.() -> Unit = {
        Copy("PC의 herdr에서 beardr: Phone setup을 열어 QR을 표시하세요. QR을 스캔하거나 주소와 직접 입력 코드를 입력하세요.", color = Ink.dim)
        if (prefill != null) {
            Copy(ExternalWarning, color = Ink.amber)
            Copy(prefill.origin, size = 12, mono = true)
        }
        notice()
        Action("QR 스캔", Modifier.fillMaxWidth(), primary = true, onClick = scan)
        Action("직접 입력", Modifier.fillMaxWidth(), onClick = manual)
        Action("설치 안내", Modifier.fillMaxWidth(), onClick = help)
        Action("데모 보기", Modifier.fillMaxWidth(), onClick = demo)
        if (privacyPolicy != null) {
            Tap(Modifier.align(Alignment.CenterHorizontally).padding(top = 8.dp), onClick = privacyPolicy) { pressed ->
                Text("개인정보처리방침", Modifier.padding(horizontal = 8.dp),
                    style = lettering(12), color = if (pressed) Ink.glyph else Ink.dim,
                    textDecoration = TextDecoration.Underline, maxLines = 1)
            }
        }
    }
    if (first) Entry("호스트 추가", body) else Page("호스트 추가", back, body)
}

@Composable
internal fun ManualPair(prefill: HostIdentity?, external: Boolean, confirm: (PairingInput) -> Unit, back: () -> Unit,
    notice: @Composable () -> Unit) =
    Page("직접 입력", back) {
        var address by remember(prefill) { mutableStateOf(prefill?.origin.orEmpty()) }
        var fingerprint by remember(prefill) { mutableStateOf(prefill?.fingerprint.orEmpty()) }
        // Never save the pairing code in Compose's saved-state registry.
        var code by remember { mutableStateOf("") }
        var failed by remember { mutableStateOf(false) }
        val focus = LocalFocusManager.current
        notice()
        if (external) Copy(ExternalWarning, color = Ink.amber)
        Field("HTTPS 게이트웨이 주소", address, { address = it; failed = false }, error = failed,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri))
        val lan = HostIdentity.needsLanFingerprint(address)
        if (lan && !supportsLan(Build.VERSION.SDK_INT)) {
            Notice("lan_android_version_unsupported", LAN_ANDROID_VERSION_GUIDANCE)
            return@Page
        }
        if (lan) Field("TLS 공개키 지문 (LAN만)", fingerprint, { fingerprint = it; failed = false }, error = failed, mono = true,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Ascii))
        Field("6자리 코드", code, { code = it; failed = false }, error = failed, mono = true,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.NumberPassword), transform = PasswordVisualTransformation())
        if (failed) Notice("pairing_input_invalid", "PC의 herdr에서 beardr: Phone setup에 표시된 HTTPS 주소와 6자리 코드를 확인하세요. LAN은 소문자 16진수 64자로 된 지문도 필요합니다.")
        Action("주소 확인", Modifier.fillMaxWidth(), primary = true) {
            val input = Pairing.manual(address, code, external, fingerprint.takeIf { lan && it.isNotBlank() })
            if (input == null) failed = true
            else { code = ""; focus.clearFocus(force = true); confirm(input) }
        }
    }

@Composable
internal fun ConfirmPair(pair: PairingInput, proceed: () -> Unit, back: () -> Unit) = Page("연결할 호스트 확인", back) {
    var checked by remember(pair) { mutableStateOf(false) }
    val pin = pair.host.fingerprint
    Heading(pair.host.name)
    Copy(pair.host.origin, size = 12, color = Ink.dim, mono = true)
    if (pair.external) Copy(ExternalWarning, color = Ink.amber)
    if (pin == null) Copy("연결할 때 Android에서 HTTPS 인증서를 확인합니다.", size = 12, color = Ink.dim)
    else {
        Copy("LAN TLS 공개키 지문 (SPKI SHA-256). PC의 herdr에서 beardr: Phone setup에 표시된 지문과 비교하세요.", size = 12, color = Ink.dim)
        Copy(pin, size = 12, color = Ink.dim, mono = true)
    }
    val needsCheck = pair.external || pin != null
    if (needsCheck) CheckLine(if (pin == null) "Phone setup의 주소와 일치합니다" else "Phone setup의 주소와 지문이 일치합니다", checked) { checked = it }
    Action("확인하고 연결", Modifier.fillMaxWidth(), primary = true, enabled = !needsCheck || checked, onClick = proceed)
    Action("취소", Modifier.fillMaxWidth(), onClick = back)
}

@Composable
internal fun LanAddressForm(host: HostIdentity, cancel: () -> Unit, confirm: (HostIdentity) -> Unit) = Modal(cancel) {
    var address by remember(host) { mutableStateOf(host.origin) }
    var failed by remember { mutableStateOf(false) }
    Heading("LAN 주소 변경", 15)
    Copy("PC의 herdr에서 beardr: Phone setup에 표시된 새 주소를 입력하세요. 저장한 공개키 지문은 바꾸지 않습니다.", color = Ink.dim)
    Field("새 HTTPS 게이트웨이 주소", address, { address = it; failed = false }, error = failed,
        keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri))
    if (failed) Notice("address_invalid", "기존 주소와 다른 사설 IPv4 HTTPS 주소를 입력하세요.")
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Action("취소", Modifier.weight(1f), onClick = cancel)
        Action("주소 확인", Modifier.weight(1f), primary = true) {
            val next = host.lanAddress(address)
            if (next == null || next == host) failed = true else confirm(next)
        }
    }
}

@Composable
internal fun CheckLine(label: String, checked: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(checked, role = Role.Checkbox, onValueChange = change),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        val shape = RoundedCornerShape(4.dp)
        Box(Modifier.size(20.dp).background(if (checked) Ink.mint else Ink.screen, shape)
            .border(1.dp, if (checked) Ink.mint else Ink.edge, shape), contentAlignment = Alignment.Center) {
            if (checked) Copy("✓", size = 13, color = Ink.screen, weight = FontWeight.Bold)
        }
        Copy(label)
    }
}

@Composable
internal fun Install(back: () -> Unit) = Page("설치 안내", back) {
    val context = LocalContext.current
    val link = stringResource(R.string.host_install_readme_url)
    SelectionContainer {
        Copy(stringResource(R.string.host_install_steps), color = Ink.dim, mono = true,
            modifier = Modifier.fillMaxWidth().background(Ink.screen, RoundedCornerShape(6.dp)).padding(12.dp))
    }
    Copy(stringResource(R.string.host_install_readme_note), color = Ink.dim)
    Action(stringResource(R.string.host_install_readme_button), outline = true) {
        try { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link))) }
        catch (_: ActivityNotFoundException) { Toast.makeText(context, R.string.host_install_no_browser, Toast.LENGTH_LONG).show() }
    }
}

@Composable
internal fun Diagnosis(steps: Map<Stage, Diagnostic>, running: Boolean, ready: Boolean, next: () -> Unit,
    share: () -> Unit, back: () -> Unit, notice: @Composable () -> Unit = {}, host: HostIdentity? = null,
    retry: (() -> Unit)? = null, recovery: HostIdentity? = null, reconnect: (HostIdentity) -> Unit = {},
    backLabel: String = "호스트 목록") = Page("연결 진단", back) {
    notice()
    if (host != null) {
        HostCaption(host)
        when {
            running -> Copy("연결 중", color = Ink.amber)
            !ready -> Copy("연결 실패", Modifier.semantics { liveRegion = LiveRegionMode.Polite }, color = Ink.amber)
        }
        if (recovery != null) Action("${recovery.shortName}에 다시 연결", Modifier.fillMaxWidth(),
            label = "다시 연결: ${recovery.displayOrigin}") { reconnect(recovery) }
        if (retry != null) Action("다시 시도", Modifier.fillMaxWidth(), outline = true, onClick = retry)
        Seam()
    }
    Stage.entries.forEach { stage ->
        val entry = steps[stage]
        val error = entry?.code
        val pending = running && stage.ordinal == steps.size
        Column(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Copy("${stage.ordinal + 1}. ${stage.label}", Modifier.weight(1f))
                val (label, color) = when {
                    error != null -> "실패" to Ink.amber
                    entry != null -> "완료" to Ink.mint
                    pending -> "확인 중" to Ink.amber
                    else -> "검사하지 않음" to Ink.faint
                }
                Copy(label, size = 12, color = color)
            }
            if (error != null) {
                Copy(error + entry.httpStatus?.let { " (HTTP $it)" }.orEmpty(), size = 11, color = Ink.amber, mono = true)
                Copy(entry.guidance.orEmpty(), size = 12, color = Ink.dim)
            }
        }
        Seam()
    }
    if (ready) Action(if (host == null) "pane 목록 열기" else "터미널 열기",
        Modifier.fillMaxWidth(), primary = true, onClick = next)
    Action("진단 정보 공유", Modifier.fillMaxWidth(), onClick = share)
    Action(backLabel, Modifier.fillMaxWidth(), onClick = back)
}

internal const val CrashExplanation = "동의하면 Firebase에 앱 크래시와 기기 정보를 보냅니다. 앱은 터미널 내용, 주소, 토큰을 보고에 직접 추가하지 않습니다."
internal const val NativeExplanation = "네이티브 보고에는 프로세스 메모리 일부를 담은 미니덤프가 포함됩니다. 터미널 내용, 주소 또는 토큰이 섞일 수 있습니다."
internal const val NoFirebase = "이 빌드에는 Firebase 설정이 없어 전송할 수 없습니다."

@Composable
internal fun FirstConsent(available: Boolean, done: (CrashConsent) -> Unit) = Entry("크래시 보고") {
    var managed by remember { mutableStateOf(false) }
    var native by remember { mutableStateOf(false) }
    Copy(CrashExplanation, color = Ink.dim)
    if (available) {
        CheckLine("앱 크래시 보고에 동의합니다", managed) { managed = it; if (!it) native = false }
        if (managed) { Copy(NativeExplanation, size = 12, color = Ink.amber); CheckLine("네이티브 크래시 보고에 동의합니다", native) { native = it } }
    } else Copy(NoFirebase, size = 12, color = Ink.dim)
    Action(if (managed) "동의하고 계속" else "보고하지 않고 계속", Modifier.fillMaxWidth(), primary = true) {
        done(if (native) CrashConsent.NATIVE else if (managed) CrashConsent.MANAGED else CrashConsent.OFF)
    }
}
