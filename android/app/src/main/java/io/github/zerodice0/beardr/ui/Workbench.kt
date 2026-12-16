package io.github.zerodice0.beardr.ui

import android.content.res.Configuration
import android.view.ViewGroup
import io.github.zerodice0.beardr.overview.OverviewView
import io.github.zerodice0.beardr.overview.overviewLiveRows
import io.github.zerodice0.beardr.overview.OverviewTarget
import io.github.zerodice0.beardr.overview.OverviewRow
import io.github.zerodice0.beardr.HerdrAction
import io.github.zerodice0.beardr.HerdrEffect
import io.github.zerodice0.beardr.HerdrKeys
import io.github.zerodice0.beardr.canCommand
import io.github.zerodice0.beardr.commandTarget
import io.github.zerodice0.beardr.match
import io.github.zerodice0.beardr.TerminalImeViewport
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
import androidx.compose.foundation.ScrollState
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
import androidx.compose.material3.Icon
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.selected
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
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import io.github.zerodice0.beardr.connection.Pane
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

private val stateNames = mapOf("blocked" to "응답 필요", "done" to "미확인 완료", "working" to "작업 중", "idle" to "대기", "unknown" to "상태 알 수 없음")
private val stateColors = mapOf("working" to Ink.amber, "blocked" to Ink.coral, "done" to Ink.mint)
private val KeyBarActionSize = 48.dp

internal data class KeyBarActions(val attachImage: Boolean, val showKeyboard: Boolean, val dpad: KeyCap?, val gutter: Dp,
    val mouseMode: Boolean = false) {
    val trailingCount get() = 1 + (if (showKeyboard) 1 else 0) + (if (attachImage) 1 else 0)
    val count get() = trailingCount + (if (dpad != null || mouseMode) 1 else 0)

    fun overlayEnd(width: Dp): Dp {
        val center = gutter + KeyBarActionSize * trailingCount + KeyBarActionSize / 2
        return (center - DpadOverlaySize / 2).coerceIn(0.dp, (width - DpadOverlaySize).coerceAtLeast(0.dp))
    }
}
private val invisible = Regex("[\\u200b\\u200e\\u200f\\u061c\\ufeff\\u202a-\\u202e\\u2066-\\u2069]")
private val spaces = Regex("[\\p{Cc}\\s]+")
internal fun display(value: String, limit: Int = 80): String {
    val text = value.replace(invisible, "").replace(spaces, " ").trim()
    return if (text.codePointCount(0, text.length) <= limit) text else text.substring(0, text.offsetByCodePoints(0, limit - 1)).trimEnd() + "…"
}
private val shellTitle = Regex("^(/.*|~(?:/.*)?) - ([\\p{L}\\p{N}_][\\p{L}\\p{N}_.+-]*)$")
internal val Pane.name get() = display(label).ifEmpty { id }
private val Pane.drawerName get() = shellTitle.matchEntire(fullLabel.ifEmpty { label })?.let {
    val (path, shell) = it.destructured
    display("$shell · ${cwdName.ifEmpty { path.trimEnd('/').substringAfterLast('/').ifEmpty { "/" } }}")
} ?: if (name == id && cwdName.isNotBlank()) display(cwdName) else name
internal val Pane.place get() = display(workspace).ifEmpty { workspaceId.ifEmpty { "터미널" } }
internal val Pane.tabName get() = display(tab).takeUnless { it.isBlank() || it == tabId || it.all(Char::isDigit) }.orEmpty()
private val Pane.state get() = agentStatus.takeIf(stateNames::containsKey) ?: if (agent.isNotBlank()) "unknown" else "terminal"
private val Pane.activity get() = display(summary, 160)
internal val Pane.group get() = host to workspaceId.ifEmpty { workspace }
internal val Pane.identity get() = host to terminal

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

internal data class ImageAttachment(val available: Boolean, val busy: Boolean, val message: String?, val pick: () -> Unit)
internal val NoImageAttachment = ImageAttachment(false, false, null) {}

private class TerminalOverlays {
    var banner: LayoutCoordinates? = null
    var expandHandle: LayoutCoordinates? = null

    fun covers(x: Float, y: Float): Boolean {
        val point = Offset(x, y)
        fun hit(coordinates: LayoutCoordinates?) =
            coordinates?.takeIf { it.isAttached }?.boundsInWindow()?.contains(point) == true
        return hit(banner) || hit(expandHandle)
    }
}

@Composable
internal fun Workbench(terminal: WorkbenchTerminal, keys: WorkbenchKeys, pane: Pane?, recent: List<Pane>, panes: List<Pane>,
    drawer: Boolean, picking: Boolean, toggleDrawer: () -> Unit, closeDrawer: () -> Unit, openAgents: () -> Unit,
    closeAgents: () -> Unit, choose: (Pane) -> Unit, settings: (() -> Unit)?, notice: @Composable () -> Unit,
    bindings: PiBindings, covered: Boolean, images: ImageAttachment = NoImageAttachment, exitDemo: (() -> Unit)? = null,
    closePane: ((CloseTarget) -> Unit)? = null, closePreview: ClosePreview? = null, hostPicker: HostPicker? = null,
    manageHosts: (() -> Unit)? = null, imeViewport: ((Density) -> TerminalImeViewport)? = null,
    split: SplitControls? = null, command: ((Pane, HerdrAction) -> Unit)? = null, herdrKeys: HerdrKeys? = null,
    interceptHerdr: Boolean = false, outputSearch: OutputSearch? = null,
    overviewPicker: (@Composable () -> Unit)? = null) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val rail = maxWidth >= 840.dp
        val railWidth = 280.dp
        val railSeam = 1.dp
        val terminalWidth = if (rail) maxWidth - railWidth - railSeam else maxWidth
        val wide = maxWidth >= 600.dp
        val drawerWidth = (maxWidth - 48.dp).coerceIn(0.dp, 320.dp)
        var sheet by remember { mutableStateOf<Pane?>(null) }
        var confirm by remember { mutableStateOf<CloseTarget?>(null) }
        val openClose: ((Pane) -> Unit)? = if (closePane == null && command == null) null else {
            { target ->
                if (pane != null) terminal.input.closeEditor()
                sheet = target
            }
        }
        val current = pane?.let { p -> panes.firstOrNull { it.identity == p.identity } ?: p }
        val reachable = panes.filter { it.selectable }
        val siblings = if (current != null && reachable.any { it.identity == current.identity }) {
            reachable.filter { it.group == current.group }
        } else emptyList()
        var attentionJump by remember { mutableStateOf<AttentionJump?>(null) }
        LaunchedEffect(current?.identity) {
            // The return path only lasts while the user stays on the pane the jump reached.
            if (attentionJump?.target != current?.identity) attentionJump = null
        }
        val waiting = blockedAgents(panes).count { it.identity != current?.identity }
        val returnPane = returnTarget(attentionJump, current, panes)
        val jumpNext: () -> Unit = {
            nextBlockedAgent(panes, current)?.let { target ->
                val started = startAttentionJump(attentionJump, current, target)
                choose(target)
                attentionJump = started
            }
        }
        val jumpBack: () -> Unit = {
            val target = returnPane
            attentionJump = null
            if (target != null) choose(target)
        }
        val profile = KeyProfile.forPane(current)
        val caps = keys.bars[profile].orEmpty().filterNot { it.isHerdr && command == null }
        val configuration = LocalConfiguration.current
        val splitControls = split?.takeIf {
            current != null && canSplit(configuration.smallestScreenWidthDp, configuration.screenWidthDp)
        }
        val hardware = configuration.keyboard == Configuration.KEYBOARD_QWERTY &&
            configuration.hardKeyboardHidden == Configuration.HARDKEYBOARDHIDDEN_NO
        val mouseMode = terminal.mouseMode
        val actions = KeyBarActions(images.available || images.busy, !hardware, caps.firstOrNull { it.isDpad },
            if (wide) 8.dp else 2.dp, mouseMode = mouseMode?.enabled == true)
        val enabled = pane != null && terminal.inputReady
        var held by remember(pane?.identity, profile, enabled, keys.collapsed) { mutableStateOf(emptySet<String>()) }
        var keyNotice by remember(pane?.identity, enabled) { mutableStateOf<String?>(null) }
        LaunchedEffect(caps) { held = retainKeyBarLatches(held, caps) }
        val dpadAvailable = (actions.mouseMode || enabled && actions.dpad != null) &&
            !keys.collapsed && !drawer && !picking && !covered && sheet == null && confirm == null
        var dpadOpen by remember(pane?.identity, profile, dpadAvailable) { mutableStateOf(false) }
        fun changeDpad(change: (DpadMode) -> DpadMode) {
            val current = DpadMode(dpadOpen, mouseMode?.enabled == true)
            val next = change(current)
            dpadOpen = next.open
            if (mouseMode != null && current.mouse != next.mouse) {
                mouseMode.enabled = next.mouse
                terminal.input.cancelMouseDrag()
                terminal.input.clearSelection()
            }
        }
        val canCommand = enabled && command != null && !covered && !picking && (rail || !drawer) &&
            sheet == null && confirm == null && terminal.input.pasteRequest == null &&
            current?.canCommand() == true && current in reachable
        var menu by remember(current?.host, current?.commandTarget(), canCommand, interceptHerdr, herdrKeys) {
            mutableStateOf(false)
        }
        val run: (HerdrAction) -> Unit = { action ->
            menu = false
            if (canCommand && terminal.input.canStartHerdr) {
                if (action == HerdrAction.GOTO) openAgents() else command?.invoke(current, action)
            }
        }
        val sendChord: (String, Boolean) -> Unit = { chord, action ->
            if (chord == HERDR_KEY && !action) {
                if (canCommand && terminal.input.canStartHerdr) {
                    held = emptySet()
                    keyNotice = null
                    menu = !menu
                    changeDpad(DpadMode::close)
                }
            } else {
                val actual = keyBarChord(chord, action, held)
                val raw = if (action) null else when (actual) {
                    "space" -> " "
                    "plus" -> "+"
                    else -> actual.takeIf { it.length == 1 }
                }
                terminal.input.sendKey(actual, raw)
            }
        }
        val sendDpad: (String) -> Unit = { sendChord(it, false) }
        // The panel belongs to one pane; switching panes or losing the connection hides it.
        var searching by remember(current?.identity, outputSearch != null) { mutableStateOf(false) }
        val searchAvailable = outputSearch != null && current != null && current in reachable
        androidx.activity.compose.BackHandler(menu) { menu = false }
        androidx.activity.compose.BackHandler(searching && searchAvailable) { searching = false }
        DpadBackHandler(dpadOpen) { changeDpad(DpadMode::close) }
        var readout by remember { mutableStateOf(false) }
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
                Panel(railWidth, current, recent, panes, choose, openAgents, settings, demo = exitDemo != null,
                    openClose = openClose, command = command, hostPicker = hostPicker, manageHosts = manageHosts, split = splitControls)
                Box(Modifier.fillMaxHeight().width(railSeam).background(Ink.seam))
            }
            Column(Modifier.weight(1f).fillMaxHeight()) {
                Header(current, recent.firstOrNull(), siblings, !rail, toggleDrawer, choose, exitDemo,
                    waiting = waiting, returnPane = returnPane, jumpNext = jumpNext, jumpBack = jumpBack,
                    openSearch = if (searchAvailable && !covered && !picking && (rail || !drawer)) {
                        { terminal.input.closeEditor(); searching = true }
                    } else null)
                if (current != null && siblings.size > 1) {
                    ChipStrip(siblings, current, choose,
                        closePane?.let { { target ->
                            terminal.input.closeEditor()
                            confirm = closeTarget(CloseKind.PANE, target, panes)
                        } })
                }
                Box(Modifier.weight(1f).fillMaxWidth().background(Ink.screen)) {
                    val overlays = remember { TerminalOverlays() }
                    if (current != null) TerminalRow(terminal, current, split) { screen, target, active ->
                        AndroidView(factory = {
                            screen.input.also { (it.parent as? ViewGroup)?.removeView(it) }
                        }, modifier = Modifier.fillMaxSize()
                            .padding(start = if (wide) 16.dp else 8.dp, end = if (wide) 12.dp else 4.dp,
                                top = if (wide) 12.dp else 6.dp, bottom = if (wide) 4.dp else 2.dp)
                            .layout { measurable, constraints ->
                                screen.input.imeViewport = imeViewport?.invoke(this) ?: TerminalImeViewport()
                                val child = measurable.measure(constraints)
                                layout(child.width, child.height) { child.placeRelative(0, 0) }
                            },
                            onReset = null,
                            onRelease = {
                                it.paneAgent = null
                                it.caretCoveredInWindow = null
                                it.dismissDpadOnTap = null
                                it.keyLatches = { emptySet() }
                                it.herdrKey = { false }
                                it.cancelHerdr = {}
                                it.keyNotice = {}
                            },
                            update = { input ->
                                screen.font(keys.font)
                                input.paneAgent = target.agent
                                if (!active) {
                                    input.caretCoveredInWindow = null
                                    input.dismissDpadOnTap = null
                                    input.keyLatches = { emptySet() }
                                    input.herdrKey = { false }
                                    input.cancelHerdr = {}
                                    input.keyNotice = {}
                                    return@AndroidView
                                }
                                // D-pad dismissal already consumes the first tap outside its buttons.
                                input.caretCoveredInWindow = { x, y ->
                                    covered || picking || sheet != null || confirm != null || (!rail && drawer) || overlays.covers(x, y)
                                }
                                input.cancelHerdr = { menu = false }
                                input.herdrKey = handler@{ candidates ->
                                    if (!canCommand || !terminal.inputReady || !menu && (!interceptHerdr || herdrKeys == null)) {
                                        menu = false
                                        return@handler false
                                    }
                                    val effect = herdrKeys.match(menu, candidates)
                                    menu = effect == HerdrEffect.Wait
                                    when (effect) {
                                        HerdrEffect.Pass -> return@handler false
                                        HerdrEffect.Wait -> { keyNotice = null; changeDpad(DpadMode::close) }
                                        HerdrEffect.Cancel -> Unit
                                        HerdrEffect.Unsupported -> keyNotice = "beardr에서 지원하지 않는 herdr 명령입니다."
                                        is HerdrEffect.Send -> input.sendHerdrPrefix(effect.chord)
                                        is HerdrEffect.Run -> run(effect.action)
                                    }
                                    true
                                }
                                input.keyLatches = { held }
                                input.keyNotice = { keyNotice = it }
                                input.dismissDpadOnTap = {
                                    val wasOpen = dpadOpen
                                    changeDpad(DpadMode::close)
                                    wasOpen
                                }
                            })
                    }
                    Column(Modifier.align(Alignment.TopCenter).onGloballyPositioned { overlays.banner = it }) {
                        if (pane == null) ConnectionBand(TerminalStatus("empty", "선택할 pane이 없습니다.", false), terminal::retry, terminal::takeOver)
                        else ConnectionBand(terminal.status, terminal::retry, terminal::takeOver)
                        if (rail || !drawer) Box(Modifier.padding(horizontal = 8.dp)) { notice() }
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
                    if (searching && searchAvailable) {
                        OutputSearchPanel(outputSearch, terminal.inputReady, terminal::scrollTo, { searching = false })
                    }
                    val preview = terminal.pinchFont
                    GridReadout(pane != null && (preview != null || readout && terminal.gridFont == keys.font), terminal.grid, preview ?: keys.font,
                        preview != null, Modifier.align(Alignment.Center))
                    Column(Modifier.align(Alignment.BottomEnd), horizontalAlignment = Alignment.End) {
                        if (pane != null && terminal.inputReady && terminal.scrolledBack) {
                            Action("맨 아래로 ↓", Modifier.padding(end = 6.dp, bottom = 6.dp), takeFocus = false,
                                onClick = terminal::scrollBottom)
                        }
                        if (dpadOpen) {
                            Box(Modifier.padding(end = actions.overlayEnd(terminalWidth), bottom = 6.dp)) {
                                DpadOverlay(keys.corners[profile].orEmpty(), sendDpad,
                                    selectMouse = if (mouseMode == null) null else { { changeDpad(DpadMode::selectMouse) } })
                            }
                        }
                        if (keys.collapsed) Tap(Modifier.size(48.dp).onGloballyPositioned { overlays.expandHandle = it },
                            label = "키 바 펼치기", takeFocus = false,
                            onClick = { keys.collapse(false) }) { pressed ->
                            val shape = RoundedCornerShape(6.dp)
                            Box(Modifier.size(width = 32.dp, height = 22.dp)
                                .background(if (pressed) Ink.key else Ink.bezel.copy(alpha = .75f), shape)
                                .border(1.dp, Ink.edge, shape), contentAlignment = Alignment.Center) {
                                Icon(KeyBarIcons.Chevron, contentDescription = null, modifier = Modifier.rotate(180f), tint = Ink.glyph)
                            }
                        }
                    }
                }
                keyNotice?.let {
                    Copy(it, Modifier.fillMaxWidth().background(Ink.bezel).padding(horizontal = 8.dp, vertical = 6.dp)
                        .semantics { liveRegion = LiveRegionMode.Polite }, color = Ink.amber, size = 12)
                }
                if (menu) HerdrMenu(herdrKeys, { menu = false }, run)
                if (!keys.collapsed) key(terminal) {
                    TerminalBar(terminal, keys, current, wide, images, actions, bindings, caps,
                        held, toggleLatch = { menu = false; held = if (it in held) held - it else held + it }, sendChord = sendChord,
                        dpadOpen = dpadOpen, dpadAvailable = dpadAvailable,
                        toggleDpad = { menu = false; changeDpad(DpadMode::tapKeyBar) }, sendDpad = sendDpad)
                }
            }
        }
        if (!rail && drawer) {
            Box(Modifier.fillMaxSize().background(Ink.curtain).clickable(remember { MutableInteractionSource() }, null,
                onClickLabel = "pane 목록 닫기", onClick = closeDrawer))
            Row {
                Panel(drawerWidth, current, recent, panes, choose, openAgents, settings, closeDrawer, demo = exitDemo != null,
                    openClose = openClose, command = command, notice = notice, hostPicker = hostPicker, manageHosts = manageHosts, split = splitControls)
                Box(Modifier.fillMaxHeight().width(1.dp).background(Ink.edge))
            }
        }
        if (picking) {
            if (overviewPicker == null) AgentPicker(panes, current, choose, closeAgents) else overviewPicker()
        }
        val sheetTarget = sheet?.let { closeTarget(CloseKind.PANE, it, panes) }
        if (!covered && openClose != null && sheetTarget != null) {
            PaneCloseSheet(sheetTarget, closeTarget(CloseKind.TAB, sheetTarget.pane, panes), closePreview, { sheet = null },
                closingAllowed = closePane != null,
                command = command?.takeIf { sheetTarget.pane.canCommand() }?.let { execute ->
                    { action -> sheet = null; execute(sheetTarget.pane, action) }
                }) {
                sheet = null
                confirm = it
            }
        }
        if (!covered && closePane != null) confirm?.let { target ->
            PaneCloseDialog(target, closePreview, { confirm = null }) {
                confirm = null
                closePane(target)
            }
        }
        if (pane != null) PasteConfirm(terminal.input)
        LaunchedEffect(covered, closePane != null, openClose != null, sheetTarget != null) {
            if (covered || openClose == null || sheetTarget == null) sheet = null
            if (covered || closePane == null) confirm = null
        }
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
    choose: (Pane) -> Unit, exitDemo: (() -> Unit)?, waiting: Int, returnPane: Pane?, jumpNext: () -> Unit,
    jumpBack: () -> Unit, openSearch: (() -> Unit)? = null) {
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
        if (openSearch != null) Action("검색", outline = true, takeFocus = false, label = "출력 검색", onClick = openSearch)
        if (returnPane != null) {
            Action("← 원래 pane", Modifier.padding(start = 4.dp), outline = true, takeFocus = false,
                label = "원래 pane으로 복귀: ${returnPane.name}", onClick = jumpBack)
        }
        if (waiting > 0) {
            Action("응답 필요 $waiting", Modifier.padding(start = 4.dp), destructive = true, takeFocus = false,
                label = "응답이 필요한 에이전트 ${waiting}개, 다음 에이전트로 이동", onClick = jumpNext)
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
private fun ChipStrip(peers: List<Pane>, current: Pane, choose: (Pane) -> Unit, close: ((Pane) -> Unit)?) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val max = maxWidth * .78f
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            peers.forEach { p -> key(p.identity) {
                val currentChip = p.identity == current.identity
                val closable = currentChip && close != null && p.selectable
                val request = remember { BringIntoViewRequester() }
                LaunchedEffect(currentChip) { if (currentChip) request.bringIntoView() }
                val shape = RoundedCornerShape(6.dp)
                Box(Modifier.bringIntoViewRequester(request), contentAlignment = Alignment.Center) {
                    Box(Modifier.matchParentSize().padding(vertical = 9.dp).background(Ink.key, shape)
                        .border(1.dp, if (currentChip) Ink.mint else Ink.edge, shape))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Tap(Modifier.widthIn(min = 48.dp, max = if (closable) (max - 48.dp).coerceAtLeast(48.dp) else max)
                            .semantics { selected = currentChip }, enabled = p.selectable, takeFocus = false,
                            onClick = { choose(p) }) { pressed ->
                            Copy(listOf(p.tabName, p.name).filter(String::isNotBlank).joinToString(" / "),
                                Modifier.background(if (pressed) Ink.keyPressed else Color.Transparent, shape).padding(horizontal = 8.dp),
                                size = 12, color = if (currentChip) Ink.glyph else Ink.dim, lines = 1)
                        }
                        if (closable) Tap(Modifier.size(48.dp), label = "${p.name} 닫기", onClick = { close?.invoke(p) }) { pressed ->
                            Copy("×", Modifier.background(if (pressed) Ink.keyPressed else Color.Transparent, shape)
                                .padding(horizontal = 8.dp).clearAndSetSemantics {}, size = 16, color = Ink.dim)
                        }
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
private fun HerdrMenu(keys: HerdrKeys?, cancel: () -> Unit, run: (HerdrAction) -> Unit) {
    Column(Modifier.fillMaxWidth().background(Ink.bezel).padding(horizontal = 8.dp, vertical = 4.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            val prefix = keys?.prefix?.let { chordCaption(it.chord) }
            Copy(if (prefix == null) "herdr 명령" else "herdr 명령 · $prefix 한 번 더 눌러 보내기",
                Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite }, color = Ink.mint, size = 12)
            Action("취소 · Esc", takeFocus = false, onClick = cancel)
        }
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            HerdrAction.entries.forEach { action ->
                val binding = keys?.commands?.firstOrNull { it.action == action && it.prefixed }
                val shortcut = binding?.let { " · ${chordCaption(it.chord.chord)}" }.orEmpty()
                Action(action.label + shortcut, takeFocus = false) { run(action) }
            }
        }
    }
}

@Composable
private fun TerminalBar(terminal: WorkbenchTerminal, keys: WorkbenchKeys, pane: Pane?, wide: Boolean, images: ImageAttachment,
    actions: KeyBarActions, bindings: PiBindings, caps: List<KeyCap>, held: Set<String>, toggleLatch: (String) -> Unit,
    sendChord: (String, Boolean) -> Unit, dpadOpen: Boolean, dpadAvailable: Boolean, toggleDpad: () -> Unit,
    sendDpad: (String) -> Unit) {
    val enabled = pane != null && terminal.inputReady
    val scrollCaps = caps.filterNot { it.isDpad }
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    if (keys.damaged) Copy("읽을 수 없던 키 바 원본을 따로 보관했습니다.", Modifier.padding(horizontal = 12.dp), size = 12, color = Ink.amber)
    Seam()
    BoxWithConstraints(Modifier.fillMaxWidth().background(Ink.screen)) {
        val unpagedWidth = with(LocalDensity.current) {
            maxWidth.roundToPx() - 2 * actions.gutter.roundToPx() - actions.count * KeyBarActionSize.roundToPx() - 1.dp.roundToPx()
        }
        // Compare with the viewport without arrows, so their own width never causes overflow.
        val measured = scroll.maxValue != Int.MAX_VALUE
        val showArrows = wide && measured && scroll.viewportSize + scroll.maxValue > unpagedWidth
        Row(Modifier.fillMaxWidth().padding(horizontal = actions.gutter),
            verticalAlignment = Alignment.CenterVertically) {
            if (showArrows) IconTap("‹", "이전 키 보기", enabled = scroll.canScrollBackward, takeFocus = false) {
                scope.launch { scroll.scrollTo((scroll.value - scroll.viewportSize).coerceAtLeast(0)) }
            }
            Box(Modifier.weight(1f)) {
                Row(Modifier.fillMaxWidth().horizontalScroll(scroll).padding(horizontal = 2.dp),
                    horizontalArrangement = Arrangement.spacedBy(if (wide) 4.dp else 2.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    val piReply = KeyProfile.forPane(pane) == KeyProfile.PI && terminal.supportsPiReply()
                    if (caps.isEmpty() && !piReply) Copy("표시할 키가 없습니다.", Modifier.padding(horizontal = 8.dp), color = Ink.faint, size = 12)
                    scrollCaps.forEach { cap ->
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
                    if (piReply) {
                        Tap(enabled = enabled, label = "마지막 답변 시작으로 이동", takeFocus = false,
                            onClick = terminal::scrollPiReply) { pressed ->
                            KeyFace("답변 시작", wide, enabled, pressed, false)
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
            if (actions.mouseMode) {
                MouseModeKey(Modifier.size(KeyBarActionSize), wide, dpadAvailable, active = true, onClick = toggleDpad)
            } else actions.dpad?.let { cap ->
                DpadControl(label = "방향키", enabled = dpadAvailable, expanded = dpadOpen,
                    send = sendDpad, tap = toggleDpad) { pressed, direction ->
                    val arrow = DpadDirection.entries.firstOrNull { it.chord == direction }?.symbol
                    KeyFace(arrow ?: cap.name, wide, dpadAvailable, pressed,
                        latched = arrow != null, outlined = dpadOpen || arrow != null)
                }
            }
            if (actions.attachImage) IconTap(KeyBarIcons.Attach, "이미지·영상 첨부", enabled = !images.busy, takeFocus = false, action = images.pick)
            if (actions.showKeyboard) IconTap(KeyBarIcons.Keyboard, "키보드 열기", enabled = enabled, takeFocus = false) { terminal.input.showKeyboard() }
            Tap(Modifier.size(KeyBarActionSize), label = "키 바 접기", takeFocus = false, onClick = { keys.collapse(true) }) { pressed ->
                Icon(KeyBarIcons.Chevron, contentDescription = null, tint = if (pressed) Ink.glyph else Ink.faint)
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
internal fun MouseModeKey(modifier: Modifier, wide: Boolean, enabled: Boolean, active: Boolean, onClick: () -> Unit) {
    Tap(modifier.semantics { if (active) selected = true }, enabled = enabled,
        label = if (active) "마우스 모드 끄기" else "마우스 모드 켜기", takeFocus = false, onClick = onClick) { pressed ->
        KeyFace("", wide, enabled, pressed, latched = active, mouseIcon = true)
    }
}

@Composable
private fun KeyFace(name: String, wide: Boolean, enabled: Boolean, pressed: Boolean, latched: Boolean,
    outlined: Boolean = false, mouseIcon: Boolean = false) {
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
        val tint = if (!enabled) Ink.faint else if (latched) Ink.mint else if (pressed) Ink.glyph else Ink.dim
        if (mouseIcon) Icon(KeyBarIcons.Mouse, contentDescription = null, tint = tint)
        else Copy(name, size = 13, mono = name.all { it.code < 128 || it in "←↓↑→⇧⌫" }, color = tint, lines = 1)
    }
}

@Composable
private fun Modifier.workbenchTopInset(): Modifier = windowInsetsPadding(
    WindowInsets.statusBars.only(WindowInsetsSides.Top)
)

@Composable
private fun PanelAgents(modifier: Modifier, openAgents: () -> Unit) {
    Tap(Modifier.fillMaxWidth().then(modifier), onClick = openAgents) { pressed ->
        val shape = RoundedCornerShape(6.dp)
        Box(Modifier.fillMaxWidth().heightIn(min = 44.dp).background(if (pressed) Ink.keyPressed else Ink.key, shape)
            .border(1.dp, Ink.edge, shape).padding(horizontal = 8.dp), contentAlignment = Alignment.CenterStart) {
            Copy("에이전트 선택", size = 12, weight = Strong)
        }
    }
}

@Composable
private fun ColumnScope.PanelList(scroll: ScrollState, reveal: Boolean, onRevealed: () -> Unit,
    content: @Composable ColumnScope.(Modifier) -> Unit) {
    var viewport by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var row by remember { mutableStateOf<LayoutCoordinates?>(null) }
    LaunchedEffect(reveal, viewport, row) {
        if (!reveal) {
            onRevealed()
            return@LaunchedEffect
        }
        val container = viewport?.takeIf { it.isAttached } ?: return@LaunchedEffect
        val target = row?.takeIf { it.isAttached } ?: return@LaunchedEffect
        try {
            val top = container.localPositionOf(target, Offset.Zero).y.roundToInt()
            val offset = paneRevealOffset(scroll.value, scroll.maxValue, top)
            if (offset != scroll.value) scroll.scrollTo(offset)
        } finally {
            // User input may cancel scrollTo, but the list still needs to be drawn.
            onRevealed()
        }
    }
    // Don't draw the list at its old offset before placing the current pane.
    val frame = if (reveal) Modifier.onGloballyPositioned { viewport = it }.drawWithContent {} else Modifier
    val target = if (reveal) Modifier.onGloballyPositioned { row = it } else Modifier
    Box(Modifier.weight(1f).then(frame), propagateMinConstraints = true) {
        Column(Modifier.verticalScroll(scroll).padding(start = 8.dp, end = 8.dp, top = 3.dp, bottom = 8.dp)) {
            content(target)
        }
    }
}

@Composable
internal fun Panel(width: Dp, selected: Pane?, recent: List<Pane>, panes: List<Pane>, choose: (Pane) -> Unit,
    openAgents: () -> Unit, settings: (() -> Unit)?, close: (() -> Unit)? = null, demo: Boolean = false,
    openClose: ((Pane) -> Unit)? = null, notice: @Composable () -> Unit = {}, hostPicker: HostPicker? = null,
    manageHosts: (() -> Unit)? = null, command: ((Pane, HerdrAction) -> Unit)? = null,
    split: SplitControls? = null) {
    var choosingSecond by remember(selected?.identity, split?.divided) { mutableStateOf(false) }
    val pick: (Pane) -> Unit = if (choosingSecond && split != null) { target ->
        if (target.identity != selected?.identity) {
            choosingSecond = false
            split.open(target)
            close?.invoke()
        }
    } else choose
    var hostsExpanded by remember(hostPicker?.current) { mutableStateOf(false) }
    val expandedHosts = hostPicker?.takeIf { hostsExpanded }
    val paneScroll = rememberScrollState()
    val expandedScroll = if (expandedHosts != null) rememberScrollState() else null
    // Only the drawer has a close control and is composed anew each time it opens.
    var initialPane by remember { mutableStateOf(if (close != null) selected?.identity else null) }
    val revealPane = initialPane?.takeIf { id -> expandedHosts == null && panes.any { it.identity == id } }
    Column(Modifier.width(width).fillMaxHeight().background(Ink.bezel)
        .then(if (close != null) Modifier.pointerInput(Unit) {
            // Join hit testing behind the controls so blank panel space won't hit the scrim.
            awaitPointerEventScope { while (true) awaitPointerEvent() }
        } else Modifier)) {
        Row(Modifier.fillMaxWidth().workbenchTopInset().height(48.dp).padding(start = if (hostPicker == null) 16.dp else 8.dp),
            verticalAlignment = Alignment.CenterVertically) {
            if (hostPicker == null) Box(Modifier.weight(1f)) { Mark(size = 16) }
            else HostPickerHeader(hostPicker.current, hostsExpanded, Modifier.weight(1f).padding(end = if (close == null) 8.dp else 0.dp)) {
                hostsExpanded = !hostsExpanded
            }
            if (demo) Copy("데모", Modifier.padding(end = 8.dp), color = Ink.mint, size = 12, weight = Strong)
            if (close != null) IconTap("×", "pane 목록 닫기", action = close)
        }
        if (expandedHosts == null) {
            PanelAgents(Modifier.padding(horizontal = 8.dp), openAgents)
            Box(Modifier.padding(horizontal = 16.dp)) { notice() }
        }
        if (expandedHosts == null && split != null && (split.divided || panes.any { it.selectable && it.identity != selected?.identity })) {
            val label = when {
                split.divided -> "선택한 pane만 보기"
                choosingSecond -> "오른쪽 pane 선택 취소"
                else -> "두 번째 pane 선택"
            }
            Action(label, Modifier.fillMaxWidth().padding(horizontal = 8.dp), takeFocus = false) {
                if (split.divided) { split.collapse(); close?.invoke() }
                else choosingSecond = !choosingSecond
            }
        }
        PanelList(expandedScroll ?: paneScroll, revealPane != null, { initialPane = null }) { target ->
            fun position(pane: Pane) = if (pane.identity == revealPane) target else Modifier
            if (expandedHosts != null) {
                val manage = manageHosts?.let { action -> { hostsExpanded = false; action() } }
                HostPickerList(expandedHosts, manage) {
                    hostsExpanded = false
                    expandedHosts.select(it)
                }
                Spacer(Modifier.height(4.dp))
                PanelAgents(Modifier, openAgents)
                Box(Modifier.padding(horizontal = 8.dp)) { notice() }
            }
            if (recent.isNotEmpty()) {
                Copy("최근 pane", Modifier.padding(start = 8.dp, top = 8.dp), size = 12, color = Ink.dim, weight = FontWeight.SemiBold)
                for (pane in recent) TreePaneRow(pane, selected, pick, openClose, 0, pane.drawerName, pane.place)
                Seam()
            }
            if (panes.isEmpty()) Copy("열 수 있는 pane 없음", Modifier.padding(8.dp), color = Ink.dim)
            panes.groupBy { it.host }.values.forEach { machine ->
                val host = machine.first()
                Row(Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, top = 12.dp, bottom = 4.dp)) {
                    Copy(display(host.machine), Modifier.weight(1f), size = 11, mono = true, color = Ink.faint, lines = 1)
                    val status = when (host.hostStatus) {
                        "connected" -> "연결됨"; "connecting" -> "연결 중"; "local" -> ""; else -> "연결 불가"
                    }
                    if (status.isNotEmpty()) Copy(status, size = 11, color = Ink.faint)
                }
                for (workspace in sidebarWorkspaces(machine)) {
                    val group = workspace.panes
                    val depth = if (workspace.indented) 1 else 0
                    val anchor = group.firstOrNull { it.canCommand() }
                    val add: (@Composable () -> Unit)? = if (anchor == null || command == null) null else {
                        { Tap(Modifier.size(48.dp), label = "${workspace.label} 새 탭", onClick = {
                            command(anchor, HerdrAction.NEW_TAB)
                        }) { pressed -> Copy("＋", color = if (pressed) Ink.glyph else Ink.mint, size = 20) } }
                    }
                    if (group.size == 1) {
                        val p = group.single()
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            TreePaneRow(p, selected, pick, openClose, depth, workspace.label,
                                listOf(p.drawerName, p.activity.ifEmpty { p.agent }).filter(String::isNotBlank)
                                    .distinct().joinToString(" · "), merged = true, modifier = Modifier.weight(1f).then(position(p)))
                            add?.invoke()
                        }
                    } else if (group.isEmpty()) {
                        TreeHeading(workspace.label, "", depth)
                    } else {
                        val tabs = group.groupBy { it.tabId }.values
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(Modifier.weight(1f)) { TreeHeading(workspace.label, "탭 ${tabs.size}개 · pane ${group.size}개", depth) }
                            add?.invoke()
                        }
                        for ((index, tab) in tabs.withIndex()) {
                            val named = tabs.size > 1
                            if (named) TreeHeading(tab.first().tabName.ifEmpty { "탭 ${index + 1}" }, "", depth + 1, caption = true)
                            for (p in tab) TreePaneRow(p, selected, pick, openClose, depth + if (named) 2 else 1,
                                p.drawerName, p.activity.ifEmpty { display(p.agent) }, modifier = position(p))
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
private fun TreeHeading(title: String, subtitle: String, depth: Int, caption: Boolean = false) {
    Column(Modifier.fillMaxWidth().treeBranch(depth, if (caption) 2.dp else 4.dp)
        .heightIn(min = if (caption) 26.dp else 48.dp).padding(end = 24.dp), verticalArrangement = Arrangement.Center) {
        Copy(title, size = if (caption) 12 else 14, color = if (caption) Ink.dim else Ink.glyph, lines = 1)
        if (subtitle.isNotEmpty()) Copy(subtitle, size = 12, color = Ink.faint, lines = 1)
    }
}

private fun Modifier.treeBranch(depth: Int, top: Dp) = drawBehind {
    if (depth > 0) {
        val x = (13 + (depth - 1) * 16).dp.toPx()
        val mid = size.height / 2f
        drawLine(Ink.edge, Offset(x, top.toPx()), Offset(x, mid), 1.dp.toPx())
        drawLine(Ink.edge, Offset(x, mid), Offset(x + 7.dp.toPx(), mid), 1.dp.toPx())
    }
}.padding(start = (8 + depth * 16).dp)

@Composable
private fun TreePaneRow(p: Pane, current: Pane?, choose: (Pane) -> Unit, openClose: ((Pane) -> Unit)?,
    depth: Int, label: String, secondary: String, merged: Boolean = false, modifier: Modifier = Modifier) {
    val active = p.identity == current?.identity
    val shape = RoundedCornerShape(6.dp)
    val close = openClose?.takeIf { p.selectable }?.let { { it(p) } }
    Tap(modifier.fillMaxWidth().clip(shape).alpha(if (p.selectable) 1f else .55f).semantics { selected = active },
        enabled = p.selectable, onClick = { choose(p) }, onLongClick = close, onLongClickLabel = "pane 메뉴 열기") { pressed ->
        val shade = if (pressed) Ink.keyPressed else if (active) Ink.key else Color.Transparent
        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).background(shade, shape).treeBranch(depth, 4.dp)
            .padding(end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            val kind = AgentKind.of(p.agent)
            // Fixed-size leading slot: the title column below keeps the remaining width and ellipsizes.
            Icon(kind.icon, contentDescription = kind.title, Modifier.padding(horizontal = 4.dp).size(16.dp),
                tint = if (kind == AgentKind.SHELL) Ink.faint else Ink.dim)
            Column(Modifier.weight(1f).padding(vertical = 5.dp)) {
                Copy(label, size = if (merged) 14 else 13, lines = 1)
                if (secondary.isNotBlank()) Copy(secondary, size = 12, color = Ink.dim, lines = 1)
            }
            // The leading icon already identifies a plain terminal, including for TalkBack.
            if (p.state != "terminal" || kind != AgentKind.SHELL) {
                Box(Modifier.size(20.dp), contentAlignment = Alignment.Center) { StateGlyph(p.state) }
            }
        }
    }
}

private data class PickerRow(val pane: Pane, val overview: OverviewRow? = null, val liveLabel: String? = null,
    val liveGroup: String? = null) {
    val group get() = (overview?.target?.binding?.group ?: liveGroup).orEmpty() to pane.host
    val gatewayLabel get() = overview?.gatewayLabel ?: liveLabel
}

@Composable
internal fun OverviewPicker(view: OverviewView, liveGroup: String?, livePanes: List<Pane>, current: Pane?,
    choose: (OverviewTarget) -> Unit, chooseLive: (Pane) -> Unit, close: () -> Unit, retry: () -> Unit, error: String?) {
    val label = if (liveGroup == null) null else view.sources.firstOrNull { it.id == liveGroup }?.gatewayLabel ?: "연결 중인 게이트웨이"
    val saved = overviewLiveRows(view, liveGroup).map { PickerRow(it.pane, it) }
    val live = livePanes.filter { it.agent.isNotBlank() }.map { PickerRow(it, liveLabel = label, liveGroup = liveGroup) }
    AgentPickerContent(live + saved,
        activeRow = { it.overview == null && it.pane.id == current?.id && it.pane.identity == current?.identity },
        choose = { row -> row.overview?.target?.let(choose) ?: chooseLive(row.pane) }, close = close, view = view, retry = retry, error = error)
}

@Composable
private fun AgentPicker(panes: List<Pane>, current: Pane?, choose: (Pane) -> Unit, close: () -> Unit) {
    AgentPickerContent(panes.filter { it.agent.isNotEmpty() }.map { PickerRow(it) },
        { it.pane.identity == current?.identity }, { choose(it.pane) }, close)
}

@Composable
private fun AgentPickerContent(agents: List<PickerRow>, activeRow: (PickerRow) -> Boolean,
    choose: (PickerRow) -> Unit, close: () -> Unit, view: OverviewView? = null,
    retry: (() -> Unit)? = null, error: String? = null) {
    val allMachine = "모든 머신"; val allProject = "모든 프로젝트"; val allState = "모든 상태"
    val sorts = listOf("주의 필요순", "머신별 최근 상태 변경순")
    var term by remember { mutableStateOf("") }
    var machineFilter by remember { mutableStateOf(allMachine) }
    var projectFilter by remember { mutableStateOf(allProject) }
    var state by remember { mutableStateOf(allState) }
    var sort by remember { mutableStateOf(sorts.first()) }
    fun machineName(row: PickerRow) = listOfNotNull(row.gatewayLabel, display(row.pane.machine)).joinToString(" / ")
    val machines = listOf(allMachine) + agents.map(::machineName).distinct()
    val projects = listOf(allProject) + agents.map { display(it.pane.project.ifEmpty { it.pane.place }) }.distinct()
    val machine = machineFilter.takeIf { it in machines } ?: allMachine
    val project = projectFilter.takeIf { it in projects } ?: allProject
    SideEffect {
        machineFilter = machine
        projectFilter = project
    }
    val urgency = listOf("blocked", "working", "done", "idle", "unknown")
    val matches = agents.filter { row ->
        val p = row.pane
        (machine == allMachine || machineName(row) == machine) &&
            (project == allProject || display(p.project.ifEmpty { p.place }) == project) &&
            (state == allState || stateNames[p.state] == state) &&
            listOf(p.name, p.place, machineName(row), p.activity, p.agent, p.project).any { it.contains(term, ignoreCase = true) }
    }
    val filtered = term.isNotEmpty() || machine != allMachine || project != allProject || state != allState
    val list = if (sort == sorts.first()) matches.sortedBy { urgency.indexOf(it.pane.state) }
        else matches.groupBy { it.group }.values.flatMap { it.sortedByDescending { row -> row.pane.stateChange } }
    Modal(close, width = 544) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Copy(if (view == null) "에이전트 선택" else "에이전트 모아보기", Modifier.weight(1f), size = 20, weight = Strong)
            if (retry != null) Action("새로고침", onClick = retry)
            Action("닫기", onClick = close)
        }
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (error != null) Copy(error, color = Ink.amber)
            if (view != null) {
                val counts = view.counts
                val worked = counts.working?.toString() ?: "확인 불가"
                val blocked = counts.blocked?.toString() ?: "확인 불가"
                Copy("작업 중 $worked · 응답 필요 $blocked", weight = Strong)
                if (counts.unknown > 0) Copy("확인하지 못한 게이트웨이 또는 머신 ${counts.unknown}곳", size = 12, color = Ink.amber)
                if (counts.pendingWorking) Copy("아직 확인하지 못한 작업 진행 신호가 있습니다.", size = 12, color = Ink.dim)
                view.sources.forEach { source ->
                    val time = source.checkedAtMs?.let { java.text.DateFormat.getDateTimeInstance().format(java.util.Date(it)) }
                    val status = if (source.issue != null || source.unavailable > 0) "확인하지 못한 항목 있음" else "확인됨"
                    Copy(listOfNotNull(source.gatewayLabel, status, time?.let { "마지막 확인 $it" }).joinToString(" · "), size = 12, color = Ink.dim)
                }
            }
            Field("이름 검색", term, { term = it })
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Select("머신", machine, machines, Modifier.weight(1f)) { machineFilter = it }
                Select("프로젝트", project, projects, Modifier.weight(1f)) { projectFilter = it }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Select("상태", state, listOf(allState) + stateNames.values, Modifier.weight(1f)) { state = it }
                Select("정렬", sort, sorts, Modifier.weight(1f)) { sort = it }
            }
            Copy("에이전트 ${list.size}개", size = 12, color = Ink.dim)
            if (list.isEmpty()) {
                val empty = when {
                    filtered -> "검색 조건에 맞는 에이전트가 없습니다."
                    view != null && view.counts.unknown > 0 -> "현재 확인된 에이전트가 없습니다."
                    else -> "표시할 에이전트가 없습니다."
                }
                Copy(empty, color = Ink.dim)
            }
            list.forEach { row ->
                val p = row.pane
                Seam()
                val active = activeRow(row)
                val shape = RoundedCornerShape(8.dp)
                Tap(Modifier.fillMaxWidth(), enabled = p.selectable, onClick = { choose(row) }) { pressed ->
                    Column(Modifier.fillMaxWidth().background(if (active || pressed) Ink.key else Color.Transparent, shape)
                        .then(if (active) Modifier.border(1.dp, Ink.mint, shape) else Modifier).padding(8.dp),
                        verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Copy(p.name + if (p.selectable) "" else " (연결할 수 없음)", Modifier.weight(1f), weight = Strong,
                                color = if (p.selectable) Ink.glyph else Ink.dim)
                            val stateName = stateNames[p.state].orEmpty()
                            val stale = row.overview?.current == false
                            Copy(if (stale) "마지막 상태: $stateName" else stateName, size = 12,
                                color = if (p.selectable && !stale) stateColors[p.state] ?: Ink.dim else Ink.dim)
                        }
                        Copy("${machineName(row)} / ${p.place}", size = 12, color = Ink.dim)
                        if (row.overview == null) {
                            Copy(p.activity.ifEmpty { "작업 요약 없음" }, color = if (p.selectable) Ink.glyph else Ink.dim)
                            // The pane being viewed already fills the screen; the overview lists summaries only.
                            if (view == null && !active) PanePreview(p, 3)
                        }
                    }
                }
            }
        }
    }
}
