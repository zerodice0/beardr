package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.HostIdentity
import java.net.IDN

// Only decode a label when it round-trips to the canonical ASCII spelling.
internal fun displayDnsName(asciiName: String): String = asciiName.split('.').joinToString(".") { label ->
    if (!label.startsWith("xn--", ignoreCase = true)) return@joinToString label
    runCatching {
        val decoded = IDN.toUnicode(label, IDN.USE_STD3_ASCII_RULES)
        decoded.takeIf { text ->
            text.none { it == '.' || it.isWhitespace() || it.isISOControl() || Character.getType(it) == Character.FORMAT.toInt() } &&
                IDN.toASCII(text, IDN.USE_STD3_ASCII_RULES).equals(label, ignoreCase = true)
        }
    }.getOrNull() ?: label
}

private val HostIdentity.displayName: String get() = if (fingerprint == null) displayDnsName(name) else name
internal val HostIdentity.shortName: String
    get() = displayName.let { if (fingerprint != null || it.all { ch -> ch in '0'..'9' || ch == '.' }) it else it.substringBefore('.') }
internal val HostIdentity.displayOrigin: String
    get() = if (displayName == name) origin else origin.replaceFirst("https://$name", "https://$displayName")

internal class HostPicker private constructor(
    val hosts: List<HostIdentity>,
    val current: HostIdentity,
    private val connect: (HostIdentity) -> Unit,
) {
    fun select(host: HostIdentity) {
        if (host != current && host in hosts) connect(host)
    }

    companion object {
        fun forHosts(hosts: List<HostIdentity>, current: HostIdentity?, connect: (HostIdentity) -> Unit): HostPicker? =
            current?.takeIf { hosts.size >= 2 && it in hosts }?.let { HostPicker(hosts, it, connect) }
    }
}

internal data class SettingsHostActions(
    val hosts: List<HostIdentity>,
    val current: HostIdentity?,
    val diagnose: (HostIdentity) -> Unit,
    val manage: (HostIdentity) -> Unit,
    val add: () -> Unit,
)

@Composable
internal fun HostPickerHeader(host: HostIdentity, expanded: Boolean, modifier: Modifier = Modifier, toggle: () -> Unit) {
    val shape = RoundedCornerShape(6.dp)
    Tap(modifier.semantics { stateDescription = if (expanded) "펼침" else "접힘" },
        label = "호스트 선택: ${host.displayOrigin}", onClick = toggle) { pressed ->
        Row(Modifier.fillMaxWidth().background(if (pressed || expanded) Ink.keyPressed else Ink.key, shape)
            .padding(horizontal = 8.dp, vertical = 9.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            Copy("›_", color = Ink.mint, size = 16, weight = Strong, mono = true)
            Copy(host.shortName, Modifier.weight(1f, fill = false), size = 16, weight = Strong, lines = 1)
            Chevron(up = expanded)
        }
    }
}

@Composable
internal fun HostPickerList(picker: HostPicker, manageHosts: (() -> Unit)? = null, choose: (HostIdentity) -> Unit) {
    val shape = RoundedCornerShape(6.dp)
    Column(Modifier.fillMaxWidth().background(Ink.key, shape).border(1.dp, Ink.edge, shape).padding(4.dp)) {
        for (host in picker.hosts) {
            val current = host == picker.current
            Tap(Modifier.fillMaxWidth().semantics { selected = current }, onClick = { choose(host) }) { pressed ->
                Row(Modifier.fillMaxWidth().background(if (current || pressed) Ink.keyPressed else Ink.key, shape)
                    .padding(horizontal = 8.dp, vertical = 5.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.width(9.dp)) { if (current) Copy("●", size = 9, color = Ink.mint) }
                    HostCaption(host, Modifier.weight(1f))
                    if (current) Copy("현재", size = 11, color = Ink.mint)
                }
            }
        }
        if (manageHosts != null) {
            Seam()
            Tap(Modifier.fillMaxWidth(), onClick = manageHosts) { pressed ->
                Copy("설정에서 호스트 관리", Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                    size = 12, color = if (pressed) Ink.glyph else Ink.mint)
            }
        }
    }
}

@Composable
internal fun SettingsHostRows(actions: SettingsHostActions) {
    for (host in actions.hosts) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically) {
            HostCaption(host, Modifier.weight(1f), current = host == actions.current)
            Action("진단", label = "연결 진단: ${host.displayOrigin}") { actions.diagnose(host) }
            IconTap("⋯", "호스트 관리: ${host.displayOrigin}") { actions.manage(host) }
        }
        Seam()
    }
    Action("호스트 추가", Modifier.fillMaxWidth(), outline = true, onClick = actions.add)
}

@Composable
internal fun HostCaption(host: HostIdentity, modifier: Modifier = Modifier, current: Boolean = false) {
    Column(modifier) {
        Row(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically) {
            Copy(host.shortName, Modifier.weight(1f, fill = false), size = 14, weight = Strong, lines = 1)
            if (current) Copy("현재 연결", Modifier.border(1.dp, Ink.mint, RoundedCornerShape(4.dp))
                .padding(horizontal = 4.dp, vertical = 2.dp), size = 11, color = Ink.mint, lines = 1)
        }
        Copy(host.displayOrigin, size = 11, color = Ink.dim, mono = true)
    }
}
