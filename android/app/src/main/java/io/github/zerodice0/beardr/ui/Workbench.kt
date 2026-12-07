package io.github.zerodice0.beardr.ui

import android.content.res.Configuration
import android.net.Uri
import android.view.ViewGroup
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.GatewayFailure
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.ByteArrayOutputStream
import java.io.IOException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private val stateNames = mapOf("blocked" to "응답 필요", "done" to "미확인 완료", "working" to "작업 중", "idle" to "대기", "unknown" to "상태 알 수 없음")
private val stateColors = mapOf("working" to Ink.amber, "blocked" to Ink.coral, "done" to Ink.mint)
private val ticks = mapOf("red" to 0xFFF7768E, "orange" to 0xFFFF9E64, "yellow" to 0xFFE0AF68, "green" to 0xFF9ECE6A,
    "blue" to 0xFF7AA2F7, "purple" to 0xFFBB9AF7, "cyan" to 0xFF7DCFFF, "magenta" to 0xFFFF7AC6)
private val invisible = Regex("[\\u200b\\u200e\\u200f\\u061c\\ufeff\\u202a-\\u202e\\u2066-\\u2069]")
private val spaces = Regex("[\\p{Cc}\\s]+")
internal fun display(value: String, limit: Int = 80): String {
    val text = value.replace(invisible, "").replace(spaces, " ").trim()
    return if (text.codePointCount(0, text.length) <= limit) text else text.substring(0, text.offsetByCodePoints(0, limit - 1)).trimEnd() + "…"
}
private val shellTitle = Regex("^(/.*|~(?:/.*)?) - ([\\p{L}\\p{N}_][\\p{L}\\p{N}_.+-]*)$")
private val Pane.name get() = display(label).ifEmpty { id }
private val Pane.drawerName get() = shellTitle.matchEntire(fullLabel.ifEmpty { label })?.let {
    val (path, shell) = it.destructured
    display("$shell · ${cwdName.ifEmpty { path.trimEnd('/').substringAfterLast('/').ifEmpty { "/" } }}")
} ?: if (name == id && cwdName.isNotBlank()) display(cwdName) else name
private val Pane.place get() = display(workspace).ifEmpty { workspaceId.ifEmpty { "터미널" } }
private val Pane.tabName get() = display(tab).takeUnless { it.isBlank() || it == tabId || it.all(Char::isDigit) }.orEmpty()
private val Pane.state get() = agentStatus.takeIf(stateNames::containsKey) ?: if (agent.isNotEmpty()) "unknown" else "terminal"
private val Pane.activity get() = display(summary, 160)
private val Pane.group get() = host to workspaceId.ifEmpty { workspace }
private val Pane.identity get() = host to terminal

@Composable
private fun StateGlyph(state: String) {
    val phase = if (state == "working") {
        val spin by rememberInfiniteTransition(label = "working").animateFloat(0f, 360f,
            infiniteRepeatable(tween(1100, easing = LinearEasing), RepeatMode.Restart), label = "working arc")
        spin
    } else 0f
    Canvas(Modifier.size(10.dp).semantics { contentDescription = stateNames[state] ?: "터미널" }) {
        val line = 1.5.dp.toPx()
        when (state) {
            "working" -> drawArc(Ink.amber, -45f + phase, 270f, false, Offset(line / 2, line / 2),
                size.copy(width = size.width - line, height = size.height - line), style = Stroke(line))
            "blocked" -> rotate(45f) { drawRoundRect(Ink.coral, Offset(size.width * .17f, size.height * .17f),
                size.copy(width = size.width * .66f, height = size.height * .66f), CornerRadius(2.dp.toPx())) }
            "done" -> {
                drawCircle(Ink.mint.copy(alpha = .5f), radius = size.width / 2 - .5.dp.toPx(), style = Stroke(1.dp.toPx()))
                drawCircle(Ink.mint, radius = size.width / 2 - 2.dp.toPx())
            }
            "terminal" -> {
                drawLine(Ink.faint, Offset(size.width * .08f, size.height * .23f), Offset(size.width * .42f, size.height * .5f), line)
                drawLine(Ink.faint, Offset(size.width * .42f, size.height * .5f), Offset(size.width * .08f, size.height * .77f), line)
                drawLine(Ink.faint, Offset(size.width * .50f, size.height * .77f), Offset(size.width, size.height * .77f), line)
            }
            else -> drawCircle(Ink.faint, radius = size.width / 2 - line / 2,
                style = Stroke(line, pathEffect = if (state == "unknown") PathEffect.dashPathEffect(floatArrayOf(line, line)) else null))
        }
    }
}

@Composable
internal fun Workbench(terminal: WorkbenchTerminal, keys: WorkbenchKeys, pane: Pane?, previous: Pane?, panes: List<Pane>,
    drawer: Boolean, picking: Boolean, toggleDrawer: () -> Unit, closeDrawer: () -> Unit, openAgents: () -> Unit,
    closeAgents: () -> Unit, choose: (Pane) -> Unit, settings: (() -> Unit)?, notice: @Composable () -> Unit,
    bindings: PiBindings, covered: Boolean, exitDemo: (() -> Unit)? = null) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val rail = maxWidth >= 840.dp
        val wide = maxWidth >= 600.dp
        val drawerWidth = (maxWidth - 48.dp).coerceIn(0.dp, 320.dp)
        val current = pane?.let { p -> panes.firstOrNull { it.identity == p.identity } ?: p }
        val siblings = if (current == null) emptyList() else panes.filter { it.group == current.group }
        val profile = KeyProfile.forPane(current)
        val caps = keys.bars[profile].orEmpty()
        val enabled = pane != null && terminal.inputReady
        var held by remember(pane?.identity, profile, enabled, keys.collapsed) { mutableStateOf(emptySet<String>()) }
        var keyNotice by remember(pane?.identity, enabled) { mutableStateOf<String?>(null) }
        LaunchedEffect(caps) { held = retainKeyBarLatches(held, caps) }
        val dpadAvailable = enabled && !keys.collapsed && caps.any { it.isDpad } && !drawer && !picking && !covered
        var dpadOpen by remember(pane?.identity, profile, dpadAvailable) { mutableStateOf(false) }
        val sendChord: (String, Boolean) -> Unit = { chord, action ->
            val actual = keyBarChord(chord, action, held)
            val raw = if (action) null else when (actual) {
                "space" -> " "
                "plus" -> "+"
                else -> actual.takeIf { it.length == 1 }
            }
            terminal.input.sendKey(actual, raw)
        }
        val sendDpad: (String) -> Unit = { sendChord(it, false) }
        DpadBackHandler(dpadOpen) { dpadOpen = false }
        var readout by remember { mutableStateOf(false) }
        val images = if (terminal is TerminalScreen) rememberImageAttachment(terminal, pane) else NoImageAttachment
        var lastFont by remember { mutableIntStateOf(keys.font) }
        LaunchedEffect(keys.font, terminal.gridFont) {
            readout = false
            if (keys.font != lastFont && terminal.gridFont == keys.font) {
                lastFont = keys.font
                readout = true
                delay(1000)
                readout = false
            }
        }
        Row(Modifier.fillMaxSize()) {
            if (rail) {
                Panel(264.dp, current, previous, panes, choose, openAgents, settings, demo = exitDemo != null)
                Box(Modifier.fillMaxHeight().width(1.dp).background(Ink.seam))
            }
            Column(Modifier.weight(1f).fillMaxHeight()) {
                Header(current, previous, siblings, !rail, toggleDrawer, choose, exitDemo)
                if (current != null && siblings.size > 1) ChipStrip(siblings, current, choose)
                Box(Modifier.weight(1f).fillMaxWidth().background(Ink.screen)) {
                    if (pane != null) {
                        AndroidView(factory = {
                            terminal.input.also { (it.parent as? ViewGroup)?.removeView(it) }
                        }, modifier = Modifier.fillMaxSize()
                            .padding(start = if (wide) 16.dp else 8.dp, end = if (wide) 12.dp else 4.dp,
                                top = if (wide) 12.dp else 6.dp, bottom = if (wide) 4.dp else 2.dp),
                            onReset = null,
                            onRelease = {
                                it.dismissDpadOnTap = null
                                it.keyLatches = { emptySet() }
                                it.keyNotice = {}
                            },
                            update = { input ->
                                terminal.font(keys.font)
                                input.keyLatches = { held }
                                input.keyNotice = { keyNotice = it }
                                input.dismissDpadOnTap = {
                                    val wasOpen = dpadOpen
                                    dpadOpen = false
                                    wasOpen
                                }
                            })
                    }
                    Column(Modifier.align(Alignment.TopCenter)) {
                        if (pane == null) ConnectionBand(TerminalStatus("empty", "선택할 pane이 없습니다.", false), terminal::retry, terminal::takeOver)
                        else ConnectionBand(terminal.status, terminal::retry, terminal::takeOver)
                        Box(Modifier.padding(horizontal = 8.dp)) { notice() }
                        if (KeyProfile.forPane(current) == KeyProfile.PI) bindings.error?.let {
                            Copy(it, Modifier.fillMaxWidth().background(Ink.bezel).padding(horizontal = 8.dp, vertical = 6.dp)
                                .semantics { liveRegion = LiveRegionMode.Polite }, color = Ink.amber, size = 12)
                        }
                        images.message?.let { message ->
                            Box(Modifier.fillMaxWidth().background(Ink.bezel).padding(horizontal = 8.dp, vertical = 6.dp)) {
                                Copy(message, Modifier.semantics { liveRegion = LiveRegionMode.Polite }, size = 12, color = Ink.dim)
                            }
                        }
                    }
                    val preview = terminal.pinchFont
                    GridReadout(pane != null && (preview != null || readout && terminal.gridFont == keys.font), terminal.grid, preview ?: keys.font,
                        preview != null, Modifier.align(Alignment.Center))
                    Column(Modifier.align(Alignment.BottomEnd), horizontalAlignment = Alignment.End) {
                        if (pane != null && terminal.inputReady && terminal.scrolledBack) {
                            Action("맨 아래로 ↓", Modifier.padding(end = 6.dp, bottom = 6.dp), takeFocus = false,
                                onClick = terminal::scrollBottom)
                        }
                        if (dpadOpen) Box(Modifier.padding(end = 8.dp, bottom = 6.dp)) {
                            DpadOverlay(keys.corners[profile].orEmpty(), sendDpad)
                        }
                        if (keys.collapsed) Tap(Modifier.size(48.dp), label = "키 바 펼치기", takeFocus = false,
                            onClick = { keys.collapse(false) }) { pressed ->
                            val shape = RoundedCornerShape(6.dp)
                            Box(Modifier.size(width = 32.dp, height = 22.dp)
                                .background(if (pressed) Ink.key else Ink.bezel.copy(alpha = .75f), shape)
                                .border(1.dp, Ink.edge, shape), contentAlignment = Alignment.Center) {
                                Chevron(up = true, color = Ink.glyph)
                            }
                        }
                    }
                }
                keyNotice?.let {
                    Copy(it, Modifier.fillMaxWidth().background(Ink.bezel).padding(horizontal = 8.dp, vertical = 6.dp)
                        .semantics { liveRegion = LiveRegionMode.Polite }, color = Ink.amber, size = 12)
                }
                if (!keys.collapsed) TerminalBar(terminal, keys, current, wide, images, bindings, caps,
                    held, toggleLatch = { held = if (it in held) held - it else held + it }, sendChord = sendChord,
                    dpadOpen = dpadOpen, dpadAvailable = dpadAvailable,
                    toggleDpad = { dpadOpen = !dpadOpen }, sendDpad = sendDpad)
            }
        }
        if (!rail && drawer) {
            Box(Modifier.fillMaxSize().background(Ink.curtain).clickable(remember { MutableInteractionSource() }, null,
                onClickLabel = "pane 목록 닫기", onClick = closeDrawer))
            Row {
                Panel(drawerWidth, current, previous, panes, choose, openAgents, settings, closeDrawer, demo = exitDemo != null)
                Box(Modifier.fillMaxHeight().width(1.dp).background(Ink.edge))
            }
        }
        if (picking) AgentPicker(panes, current, choose, closeAgents)
    }
}

@Composable
private fun GridReadout(visible: Boolean, grid: Pair<Int, Int>, font: Int, preview: Boolean, modifier: Modifier) {
    AnimatedVisibility(visible, modifier.clearAndSetSemantics {},
        enter = fadeIn(tween(160, easing = LinearOutSlowInEasing)), exit = fadeOut(tween(0))) {
        val (cols, rows) = grid
        val shape = RoundedCornerShape(10.dp)
        Column(Modifier.background(Ink.bezel.copy(alpha = .88f), shape)
            .border(1.dp, Ink.edge, shape).padding(horizontal = 16.dp, vertical = 10.dp),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            if (preview) Copy("$font px", size = 20, mono = true, weight = FontWeight.SemiBold)
            else {
                Copy("$cols×$rows", size = 20, mono = true, weight = FontWeight.SemiBold)
                Copy("$font px", size = 11, mono = true, color = Ink.faint)
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Header(pane: Pane?, previous: Pane?, peers: List<Pane>, menu: Boolean, openMenu: () -> Unit,
    choose: (Pane) -> Unit, exitDemo: (() -> Unit)?) {
    val currentOpenMenu by rememberUpdatedState(openMenu)
    val currentChoose by rememberUpdatedState(choose)
    val lastPane = previous?.takeIf { it.selectable }
    Row(Modifier.fillMaxWidth().background(Ink.bezel).workbenchTopInset().padding(horizontal = if (menu) 4.dp else 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (menu) IconTap("≡", "pane 메뉴", takeFocus = false, action = openMenu)
        val color = Ink.glyph
        Column(Modifier.weight(1f).heightIn(min = 48.dp).clip(RoundedCornerShape(8.dp))
            .semantics {
                if (menu) {
                    contentDescription = "pane 목록"
                    role = Role.Button
                    onClick { openMenu(); true }
                }
                if (lastPane != null) onLongClick(label = "직전에 본 pane") { choose(lastPane); true }
            }
            .pointerInput(menu, lastPane) {
                if (menu || lastPane != null) detectTapGestures(
                    onTap = if (menu) { _ -> currentOpenMenu() } else null,
                    onLongPress = lastPane?.let { target -> { _ -> currentChoose(target) } })
            }
            .pointerInput(pane, peers) {
                val index = peers.indexOfFirst { it.identity == pane?.identity }
                if (index < 0 || peers.size < 2) return@pointerInput
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    var horizontal = false
                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id } ?: break
                        if (change.isConsumed || event.changes.count { it.pressed } > 1) break
                        val delta = change.position - down.position
                        val x = kotlin.math.abs(delta.x)
                        val y = kotlin.math.abs(delta.y)
                        if (!change.pressed) {
                            if (horizontal && x >= 44.dp.toPx() && x >= 1.5f * y) {
                                val next = index + if (delta.x < 0) 1 else -1
                                peers.getOrNull(next)?.takeIf { it.selectable }?.let(currentChoose)
                            }
                            break
                        }
                        if (!horizontal && y >= viewConfiguration.touchSlop && x < 1.5f * y) break
                        if (x >= viewConfiguration.touchSlop && x >= 1.5f * y) horizontal = true
                        if (horizontal) change.consume()
                    }
                }
            }.padding(horizontal = 8.dp, vertical = 4.dp), verticalArrangement = Arrangement.Center) {
            if (pane == null) Copy("pane 목록", weight = FontWeight.SemiBold)
            else {
                val showState = pane.state != "terminal"
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (showState) StateGlyph(pane.state)
                    val place = listOfNotNull(display(pane.machine).takeIf { pane.host != "local" }, pane.place, pane.tabName.ifEmpty { null })
                    Copy(place.joinToString(" › "), Modifier.weight(1f, fill = false), color = color, weight = FontWeight.SemiBold, lines = 1)
                    if (pane.activity.isNotEmpty()) Copy(pane.name, Modifier.weight(.65f, fill = false), color = Ink.faint, size = 12, lines = 1)
                }
                Copy(pane.activity.ifEmpty { pane.name }, Modifier.padding(start = if (showState) 16.dp else 0.dp),
                    color = Ink.dim, size = 12, lines = 1)
            }
        }
        if (exitDemo != null) {
            Copy("데모", Modifier.background(Ink.screen, RoundedCornerShape(5.dp)).padding(horizontal = 6.dp, vertical = 3.dp),
                color = Ink.mint, size = 12, weight = Strong)
            Action("나가기", Modifier.padding(start = 4.dp), takeFocus = false, onClick = exitDemo)
        }
    }
    Seam()
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ChipStrip(peers: List<Pane>, current: Pane, choose: (Pane) -> Unit) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val max = maxWidth * .78f
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            peers.forEach { p -> key(p.identity) {
                val selected = p.identity == current.identity
                val request = remember { BringIntoViewRequester() }
                LaunchedEffect(selected) { if (selected) request.bringIntoView() }
                Tap(Modifier.widthIn(min = 48.dp, max = max).bringIntoViewRequester(request), enabled = p.selectable, takeFocus = false,
                    onClick = { choose(p) }) { pressed ->
                    val shape = RoundedCornerShape(6.dp)
                    Box(Modifier.heightIn(min = 30.dp).background(if (pressed) Ink.keyPressed else Ink.key, shape)
                        .border(1.dp, if (selected) Ink.mint else Ink.edge, shape).padding(horizontal = 8.dp, vertical = 4.dp),
                        contentAlignment = Alignment.Center) {
                        Copy(listOf(p.tabName, p.name).filter(String::isNotBlank).joinToString(" / "),
                            size = 12, color = if (selected) Ink.glyph else Ink.dim, lines = 1)
                    }
                }
            } }
        }
    }
    Seam()
}

@Composable
private fun ConnectionBand(status: TerminalStatus, retry: () -> Unit, takeOver: () -> Unit) {
    if (status.code == "ws_ready") return
    val message = when (status.code) {
        "ws_observer" -> "보기 중 · 입력권 대기"
        "attach_busy" -> "다른 클라이언트가 이 pane에 연결되어 있습니다."
        "ws_closed" -> "연결 종료"
        else -> status.guidance
    }
    val busy = status.code in setOf("attach_busy", "ws_observer")
    Column(Modifier.fillMaxWidth().background(Ink.bezel)) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Copy(message, Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite }, color = Ink.amber)
            if (busy || status.code == "ws_takeover") Action(if (busy) "연결 가져오기" else "다시 가져오기",
                outline = true, takeFocus = false, onClick = takeOver)
            else if (status.retry && status.code !in setOf("auth_ws", "unauthenticated", "unknown_host")) Action("다시 연결", outline = true, takeFocus = false, onClick = retry)
        }
        Seam()
    }
}

@Composable
private fun TerminalBar(terminal: WorkbenchTerminal, keys: WorkbenchKeys, pane: Pane?, wide: Boolean, images: ImageAttachment,
    bindings: PiBindings, caps: List<KeyCap>, held: Set<String>, toggleLatch: (String) -> Unit,
    sendChord: (String, Boolean) -> Unit, dpadOpen: Boolean, dpadAvailable: Boolean, toggleDpad: () -> Unit,
    sendDpad: (String) -> Unit) {
    val enabled = pane != null && terminal.inputReady
    val configuration = LocalConfiguration.current
    val hardware = configuration.keyboard == Configuration.KEYBOARD_QWERTY &&
        configuration.hardKeyboardHidden == Configuration.HARDKEYBOARDHIDDEN_NO
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    if (keys.damaged) Copy("읽을 수 없던 키 바 원본을 따로 보관했습니다.", Modifier.padding(horizontal = 12.dp), size = 12, color = Ink.amber)
    Seam()
    BoxWithConstraints(Modifier.fillMaxWidth().background(Ink.screen)) {
        val gutter = if (wide) 8.dp else 2.dp
        val attachImage = images.available || images.busy
        val actionCount = 1 + (if (hardware) 0 else 1) + (if (attachImage) 1 else 0)
        val unpagedWidth = with(LocalDensity.current) {
            maxWidth.roundToPx() - 2 * gutter.roundToPx() - actionCount * 48.dp.roundToPx() - 1.dp.roundToPx()
        }
        // Compare with the viewport without arrows, so their own width never causes overflow.
        val measured = scroll.maxValue != Int.MAX_VALUE
        val showArrows = wide && measured && scroll.viewportSize + scroll.maxValue > unpagedWidth
        Row(Modifier.fillMaxWidth().padding(horizontal = gutter),
            verticalAlignment = Alignment.CenterVertically) {
            if (showArrows) IconTap("‹", "이전 키 보기", enabled = scroll.canScrollBackward, takeFocus = false) {
                scope.launch { scroll.scrollTo((scroll.value - scroll.viewportSize).coerceAtLeast(0)) }
            }
            Box(Modifier.weight(1f)) {
                Row(Modifier.fillMaxWidth().horizontalScroll(scroll).padding(horizontal = 2.dp),
                    horizontalArrangement = Arrangement.spacedBy(if (wide) 4.dp else 2.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    if (caps.isEmpty()) Copy("표시할 키가 없습니다.", Modifier.padding(horizontal = 8.dp), color = Ink.faint, size = 12)
                    caps.forEach { cap ->
                        if (cap.isDpad) {
                            DpadControl(label = "방향키", enabled = dpadAvailable, expanded = dpadOpen,
                                send = sendDpad, tap = toggleDpad) { pressed, direction ->
                                val arrow = DpadDirection.entries.firstOrNull { it.chord == direction }?.symbol
                                KeyFace(arrow ?: cap.name, wide, dpadAvailable, pressed,
                                    latched = arrow != null, outlined = dpadOpen || arrow != null)
                            }
                            return@forEach
                        }
                        val latched = cap.value in held && cap.latch
                        val chord = if (cap.action) bindings.chord(cap.value, pane?.hostPlatform.orEmpty()) else cap.value
                        val keyEnabled = enabled && chord != null
                        val repeatable = chord != null && keyBarRepeats(chord)
                        var repeated by remember(cap) { mutableStateOf(false) }
                        val send by rememberUpdatedState(sendChord)
                        fun sendCap() { if (chord != null) send(chord, cap.action) }
                        val unavailable = if (chord == null) "${cap.name}: ${bindings.unavailable(cap.value)}" else null
                        Tap(enabled = keyEnabled, label = unavailable, takeFocus = false, onClick = {
                            if (cap.latch) toggleLatch(cap.value)
                            else if (!repeated) sendCap()
                        }) { pressed ->
                            LaunchedEffect(pressed, keyEnabled, chord) {
                                if (pressed && keyEnabled && repeatable) {
                                    repeated = false
                                    delay(KEY_REPEAT_START_MS)
                                    repeated = true
                                    while (true) { sendCap(); delay(KEY_REPEAT_INTERVAL_MS) }
                                } else if (repeated) {
                                    delay(KEY_REPEAT_INTERVAL_MS)
                                    repeated = false
                                }
                            }
                            KeyFace(cap.name, wide, keyEnabled, pressed, latched)
                        }
                    }
                }
                if (!showArrows && measured && scroll.canScrollBackward) {
                    Box(Modifier.align(Alignment.CenterStart).size(14.dp, 48.dp)
                        .background(Brush.horizontalGradient(listOf(Ink.screen, Color.Transparent))))
                }
                if (!showArrows && measured && scroll.canScrollForward) {
                    Box(Modifier.align(Alignment.CenterEnd).size(14.dp, 48.dp)
                        .background(Brush.horizontalGradient(listOf(Color.Transparent, Ink.screen))))
                }
            }
            if (showArrows) IconTap("›", "다음 키 보기", enabled = scroll.canScrollForward, takeFocus = false) {
                scope.launch { scroll.scrollTo((scroll.value + scroll.viewportSize).coerceAtMost(scroll.maxValue)) }
            }
            Box(Modifier.height(25.dp).width(1.dp).background(Ink.seam))
            if (attachImage) IconTap("▧", "이미지 첨부", enabled = !images.busy, takeFocus = false, action = images.pick)
            if (!hardware) IconTap("⌨", "키보드 열기", enabled = enabled, takeFocus = false) { terminal.input.showKeyboard() }
            Tap(Modifier.size(48.dp), label = "키 바 접기", takeFocus = false, onClick = { keys.collapse(true) }) { pressed ->
                Chevron(color = if (pressed) Ink.glyph else Ink.faint)
            }
        }
    }
}

internal fun keyBarChord(chord: String, action: Boolean, held: Set<String>): String =
    if (action || '+' in chord) chord else (held.sorted() + chord).joinToString("+")

private val repeatableKeys = setOf("left", "right", "up", "down", "backspace", "delete", "home", "end", "pageup", "pagedown")
internal fun keyBarRepeats(chord: String) = chord.substringAfterLast('+') in repeatableKeys
internal fun retainKeyBarLatches(held: Set<String>, caps: List<KeyCap>): Set<String> =
    held.intersect(caps.filter { it.latch }.map { it.value })

@Composable
private fun KeyFace(name: String, wide: Boolean, enabled: Boolean, pressed: Boolean, latched: Boolean, outlined: Boolean = false) {
    val fill = when {
        !enabled -> Color.Transparent
        latched -> Ink.mint.copy(alpha = .16f)
        pressed -> Color.White.copy(alpha = .14f)
        else -> Color.White.copy(alpha = .045f)
    }
    val shape = RoundedCornerShape(5.dp)
    Box(Modifier.heightIn(min = 28.dp).widthIn(min = 36.dp).background(fill, shape)
        .then(when {
            outlined -> Modifier.border(1.dp, Ink.mint, shape)
            latched -> Modifier.border(1.dp, Ink.mint.copy(alpha = .6f), shape)
            else -> Modifier
        })
        .then(if (!enabled) Modifier.drawBehind {
            val line = 1.dp.toPx()
            drawRoundRect(Ink.edge, Offset(line / 2, line / 2), size.copy(width = size.width - line, height = size.height - line),
                CornerRadius(5.dp.toPx()), style = Stroke(line, pathEffect = PathEffect.dashPathEffect(floatArrayOf(line * 2, line * 2))))
        } else Modifier).padding(horizontal = if (wide) 10.dp else 8.dp), contentAlignment = Alignment.Center) {
        Copy(name, size = 13, mono = name.all { it.code < 128 || it in "←↓↑→⇧⌫" },
            color = if (!enabled) Ink.faint else if (latched) Ink.mint else if (pressed) Ink.glyph else Ink.dim, lines = 1)
    }
}

private data class ImageAttachment(val available: Boolean, val busy: Boolean, val message: String?, val pick: () -> Unit)
private val NoImageAttachment = ImageAttachment(false, false, null) {}

@Composable
private fun rememberImageAttachment(terminal: TerminalScreen, pane: Pane?): ImageAttachment {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val selected by rememberUpdatedState(pane?.let { it.host to it.terminal })
    var pickingFor by remember { mutableStateOf<Pair<String, String>?>(null) }
    var workingFor by remember { mutableStateOf<Pair<String, String>?>(null) }
    var message by remember { mutableStateOf<String?>(null) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        val target = pickingFor
        pickingFor = null
        if (uri != null && target != null && target == selected) {
            workingFor = target
            scope.launch {
                message = "이미지를 올리는 중입니다."
                try {
                    val bytes = withContext(Dispatchers.IO) { readImage(context.contentResolver, uri) }
                    // The picker can cover the activity, which intentionally detaches the terminal.
                    // Wait for the same pane to regain a writer instead of sending to a different pane.
                    val upload = withTimeoutOrNull(7000) {
                        snapshotFlow { selected == target && terminal.canAttachImage }.first { it }
                        terminal.imageTarget()
                    } ?: throw IOException()
                    val fallback = upload(bytes)
                    if (selected == target) message = if (fallback)
                        "게이트웨이 상태 폴더에 이미지를 저장하고 경로를 넣었습니다."
                    else "입력 줄에 이미지 경로를 넣었습니다."
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failed: GatewayFailure) {
                    if (selected == target) message = failed.guidance
                } catch (_: Exception) {
                    if (selected == target) message = "이미지를 첨부하지 못했습니다. 연결 상태를 확인하세요."
                } finally {
                    workingFor = null
                    if (selected != target) message = null
                }
            }
        }
    }
    LaunchedEffect(selected) { message = null }
    LaunchedEffect(message, workingFor) {
        if (message != null && workingFor == null) { delay(6000); message = null }
    }
    return ImageAttachment(terminal.canAttachImage, pickingFor != null || workingFor != null, message) {
        if (terminal.canAttachImage && pickingFor == null && workingFor == null) {
            pickingFor = selected
            picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
        }
    }
}

private fun readImage(resolver: android.content.ContentResolver, uri: Uri): ByteArray {
    val source = resolver.openInputStream(uri) ?: throw IOException()
    return source.use {
        val output = ByteArrayOutputStream()
        val block = ByteArray(8192)
        while (true) {
            val count = source.read(block)
            if (count < 0) break
            if (output.size() + count > Gateway.MAX_IMAGE_BYTES) throw GatewayFailure("image_too_large", "이미지는 32 MiB 이하만 보낼 수 있습니다.")
            output.write(block, 0, count)
        }
        output.toByteArray()
    }
}

@Composable
private fun Modifier.workbenchTopInset(): Modifier = windowInsetsPadding(
    WindowInsets.statusBars.only(WindowInsetsSides.Top)
)

@Composable
private fun Panel(width: Dp, selected: Pane?, previous: Pane?, panes: List<Pane>, choose: (Pane) -> Unit,
    openAgents: () -> Unit, settings: (() -> Unit)?, close: (() -> Unit)? = null, demo: Boolean = false) {
    Column(Modifier.width(width).fillMaxHeight().background(Ink.bezel)
        .then(if (close != null) Modifier.pointerInput(Unit) {
            // Join hit testing behind the controls so blank panel space won't hit the scrim.
            awaitPointerEventScope { while (true) awaitPointerEvent() }
        } else Modifier)) {
        Row(Modifier.fillMaxWidth().workbenchTopInset().height(48.dp).padding(start = 16.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f)) { Mark(size = 16) }
            if (demo) Copy("데모", Modifier.padding(end = 8.dp), color = Ink.mint, size = 12, weight = Strong)
            if (close != null) IconTap("×", "pane 목록 닫기", action = close)
        }
        Tap(Modifier.fillMaxWidth().padding(horizontal = 8.dp), onClick = openAgents) { pressed ->
            Box(Modifier.fillMaxWidth().background(if (pressed) Ink.key else Color.Transparent).padding(horizontal = 8.dp)) {
                Copy("에이전트 선택", size = 12, weight = Strong)
            }
        }
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())
            .padding(start = 8.dp, end = 8.dp, top = 3.dp, bottom = 8.dp)) {
            if (previous != null) {
                Copy("최근 pane", Modifier.padding(horizontal = 8.dp), size = 12, color = Ink.dim, weight = FontWeight.SemiBold)
                PaneRow(previous, selected, choose, previous.place)
                Seam()
            }
            if (panes.isEmpty()) Copy("열 수 있는 pane 없음", Modifier.padding(8.dp), color = Ink.dim)
            panes.groupBy { it.host }.values.forEach { machine ->
                val host = machine.first()
                Row(Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, top = 10.dp, bottom = 2.dp)) {
                    Copy(display(host.machine), Modifier.weight(1f), size = 12, mono = true, color = Ink.faint, lines = 1)
                    val status = when (host.hostStatus) {
                        "connected" -> "연결됨"; "connecting" -> "연결 중"; "local" -> ""; else -> "연결 불가"
                    }
                    if (status.isNotEmpty()) Copy(status, size = 11, color = Ink.faint)
                }
                machine.groupBy { it.workspaceId.ifEmpty { it.workspace } }.values.forEach { group ->
                    val first = group.first()
                    Column(Modifier.fillMaxWidth().padding(start = if (first.linkedWorktree) 13.dp else 0.dp,
                        top = if (first.linkedWorktree) 2.dp else 6.dp)
                        .background(if (first.linkedWorktree) Color.Transparent else Color.White.copy(alpha = .028f), RoundedCornerShape(8.dp))
                        .padding(bottom = 2.dp)) {
                        Copy(first.place, Modifier.padding(start = 8.dp, top = 8.dp), size = 12, color = Ink.dim,
                            weight = FontWeight.SemiBold, lines = 1)
                        group.groupBy { it.tabId }.values.forEachIndexed { index, tab ->
                            Column(Modifier.padding(top = if (index > 0) 4.dp else 0.dp)) {
                                val title = tab.first().tabName
                                if (title.isNotEmpty()) Copy(title, Modifier.padding(start = 26.dp, top = 4.dp), size = 11, color = Ink.faint)
                                tab.forEach { PaneRow(it, selected, choose) }
                            }
                        }
                    }
                }
                Seam()
            }
        }
        Seam()
        if (settings != null) Tap(Modifier.fillMaxWidth().padding(horizontal = 8.dp), onClick = settings) { pressed ->
            Row(Modifier.fillMaxWidth().background(if (pressed) Ink.key else Color.Transparent).padding(horizontal = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                Canvas(Modifier.size(20.dp)) {
                    val unit = size.width / 20f
                    listOf(7f, 13f, 8f).forEachIndexed { i, x ->
                        val y = 5f + 5f * i
                        val width = 1.35.dp.toPx()
                        drawLine(Ink.dim, Offset(3.5f * unit, y * unit), Offset(16.5f * unit, y * unit), width, StrokeCap.Round)
                        drawLine(Ink.dim, Offset(x * unit, (y - 2) * unit), Offset(x * unit, (y + 2) * unit), width, StrokeCap.Round)
                    }
                }
                Copy("설정")
            }
        }
    }
}

@Composable
private fun PaneRow(p: Pane, current: Pane?, choose: (Pane) -> Unit, secondary: String = p.activity) {
    val active = p.identity == current?.identity
    val shape = RoundedCornerShape(8.dp)
    Tap(Modifier.fillMaxWidth().clip(shape).alpha(if (p.selectable) 1f else .60f), enabled = p.selectable,
        onClick = { choose(p) }) { pressed ->
        val shade = if (active || pressed) Ink.key else Color.Transparent
        Column(Modifier.fillMaxWidth().heightIn(min = 48.dp).background(shade, shape)
            .then(if (active) Modifier.border(1.dp, Ink.mint.copy(alpha = .30f), shape) else Modifier)
            .drawBehind {
                ticks[p.color]?.let { tick -> drawRect(Color(tick).copy(alpha = .85f), Offset.Zero, size.copy(width = 2.dp.toPx())) }
            }.padding(start = 8.dp, end = 8.dp, top = 5.dp, bottom = 6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                StateGlyph(p.state)
                Copy(p.drawerName, weight = if (active) Strong else FontWeight.Normal, lines = 1)
            }
            if (secondary.isNotBlank()) Copy(secondary, Modifier.padding(start = 18.dp), size = 12, color = if (active) Ink.summary else Ink.faint, lines = 1)
        }
    }
}

@Composable
private fun AgentPicker(panes: List<Pane>, current: Pane?, choose: (Pane) -> Unit, close: () -> Unit) {
    val agents = panes.filter { it.agent.isNotEmpty() }
    val allMachine = "모든 머신"; val allProject = "모든 프로젝트"; val allState = "모든 상태"
    val sorts = listOf("주의 필요순", "머신별 최근 상태 변경순")
    var term by remember { mutableStateOf("") }
    var machine by remember { mutableStateOf(allMachine) }
    var project by remember { mutableStateOf(allProject) }
    var state by remember { mutableStateOf(allState) }
    var sort by remember { mutableStateOf(sorts.first()) }
    val urgency = listOf("blocked", "working", "done", "idle", "unknown")
    val matches = agents.filter { p -> (machine == allMachine || display(p.machine) == machine) &&
        (project == allProject || display(p.project.ifEmpty { p.place }) == project) &&
        (state == allState || stateNames[p.state] == state) &&
        listOf(p.name, p.place, p.machine, p.activity, p.agent).any { it.contains(term, ignoreCase = true) } }
    val filtered = term.isNotEmpty() || machine != allMachine || project != allProject || state != allState
    val list = if (sort == sorts.first()) matches.sortedBy { urgency.indexOf(it.state) }
        else matches.groupBy { it.host }.values.flatMap { it.sortedByDescending(Pane::stateChange) }
    Modal(close, width = 544) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Copy("에이전트 선택", Modifier.weight(1f), size = 20, weight = Strong)
            Action("닫기", onClick = close)
        }
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Field("이름 검색", term, { term = it })
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Select("머신", machine, listOf(allMachine) + agents.map { display(it.machine) }.distinct(), Modifier.weight(1f)) { machine = it }
                Select("프로젝트", project, listOf(allProject) + agents.map { display(it.project.ifEmpty { it.place }) }.distinct(), Modifier.weight(1f)) { project = it }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Select("상태", state, listOf(allState) + stateNames.values, Modifier.weight(1f)) { state = it }
                Select("정렬", sort, sorts, Modifier.weight(1f)) { sort = it }
            }
            Copy("에이전트 ${list.size}개", size = 12, color = Ink.dim)
            if (list.isEmpty()) {
                Copy(if (filtered) "검색 조건에 맞는 에이전트가 없습니다." else "표시할 에이전트가 없습니다.", color = Ink.dim)
            }
            list.forEach { p ->
                Seam()
                val active = p.identity == current?.identity
                val shape = RoundedCornerShape(8.dp)
                Tap(Modifier.fillMaxWidth(), enabled = p.selectable, onClick = { choose(p) }) { pressed ->
                    Column(Modifier.fillMaxWidth().background(if (active || pressed) Ink.key else Color.Transparent, shape)
                        .then(if (active) Modifier.border(1.dp, Ink.mint, shape) else Modifier).padding(8.dp),
                        verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Copy(p.name + if (p.selectable) "" else " (연결할 수 없음)", Modifier.weight(1f), weight = Strong,
                                color = if (p.selectable) Ink.glyph else Ink.dim)
                            Copy(stateNames[p.state].orEmpty(), size = 12, color = if (p.selectable) stateColors[p.state] ?: Ink.dim else Ink.dim)
                        }
                        Copy("${display(p.machine)} / ${p.place}", size = 12, color = Ink.dim)
                        Copy(p.activity.ifEmpty { "작업 요약 없음" }, color = if (p.selectable) Ink.glyph else Ink.dim)
                    }
                }
            }
        }
    }
}
