package io.github.zerodice0.beardr.demo

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import io.github.zerodice0.beardr.TerminalInputView
import io.github.zerodice0.beardr.TerminalSurface
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.ui.Copy
import io.github.zerodice0.beardr.ui.DpadCorner
import io.github.zerodice0.beardr.ui.Ink
import io.github.zerodice0.beardr.ui.KeyProfile
import io.github.zerodice0.beardr.ui.Page
import io.github.zerodice0.beardr.ui.PiBindings
import io.github.zerodice0.beardr.ui.TerminalStatus
import io.github.zerodice0.beardr.ui.Workbench
import io.github.zerodice0.beardr.ui.WorkbenchKeys
import io.github.zerodice0.beardr.ui.WorkbenchTerminal
import io.github.zerodice0.beardr.ui.defaultKeys

@Composable
internal fun DemoScreen(resumed: Boolean, exit: () -> Unit) {
    val context = LocalContext.current
    val keys = remember { DemoKeys() }
    val terminal = remember(context) {
        try { DemoTerminal(context, keys) }
        catch (_: LinkageError) { null }
        catch (_: Exception) { null }
    }
    if (terminal == null) {
        BackHandler(onBack = exit)
        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            Page("데모", exit) { Copy("데모 터미널을 열지 못했습니다.", color = Ink.amber) }
        }
        return
    }
    var previous by remember { mutableStateOf<Pane?>(null) }
    var drawer by remember { mutableStateOf(false) }
    var picking by remember { mutableStateOf(false) }
    fun close() { terminal.input.closeEditor(); exit() }
    BackHandler {
        when {
            picking -> picking = false
            drawer -> drawer = false
            else -> close()
        }
    }
    LaunchedEffect(resumed) { terminal.setResumed(resumed) }
    DisposableEffect(terminal) { onDispose(terminal::close) }
    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom))
        .imePadding()) {
        Workbench(terminal, keys, terminal.pane, previous, terminal.catalog.panes, drawer, picking,
            toggleDrawer = { terminal.input.closeEditor(); drawer = !drawer }, closeDrawer = { drawer = false },
            openAgents = { terminal.input.closeEditor(); picking = true }, closeAgents = { picking = false },
            choose = { pane ->
                if (pane != terminal.pane) { previous = terminal.pane; terminal.select(pane) }
                drawer = false
                picking = false
            }, settings = null, notice = {}, bindings = PiBindings(terminal.catalog.bindings(terminal.pane.host)), covered = false,
            exitDemo = ::close)
    }
}

private class DemoKeys : WorkbenchKeys {
    override val bars = KeyProfile.entries.associateWith(::defaultKeys)
    override val corners = KeyProfile.entries.associateWith { DpadCorner.entries.associateWith { it.default } }
    override var font by mutableIntStateOf(15)
    override var collapsed by mutableStateOf(false)
        private set
    override fun collapse(value: Boolean) { collapsed = value }
}

private class DemoTerminal(context: Context, keys: DemoKeys) : WorkbenchTerminal {
    val catalog = DemoCatalog(context.assets.open("demo/demo-panes.json").bufferedReader().use { it.readText() })
    var pane by mutableStateOf(catalog.panes.first())
        private set
    override var status by mutableStateOf(TerminalStatus("demo_loading", "녹화 화면을 여는 중", false))
        private set
    override var inputReady by mutableStateOf(false)
        private set
    override var grid by mutableStateOf(0 to 0)
        private set
    override var gridFont by mutableStateOf<Int?>(null)
        private set
    override var pinchFont by mutableStateOf<Int?>(null)
        private set
    private var paused = false
    private var closed = false
    private val surface = TerminalSurface(context, ::resize, ::cursor, ::diagnostic, ::contextLost)
    private val playback = DemoPlayback(context.assets.open("demo/terminal-recording.json").bufferedReader().use { it.readText() }, catalog) { bytes, snapshot ->
        surface.receive(surface.generation, bytes, snapshot) {}
    }
    override val input = TerminalInputView(context, surface, playback::text, playback::key, { _, _, _ -> },
        { pinchFont = it }, { keys.font = it.coerceIn(10, 26) }, {}, {}).apply { piPane = pane.agent == "pi" }

    private fun resize(result: IntArray, font: Int) {
        if (closed) return
        input.cellSize = result.copyOfRange(2, 4)
        grid = result[0] to result[1]
        gridFont = font
        if (!inputReady && result[0] > 0 && result[1] > 0 && status.code != "demo_render_failed") {
            playback.select(pane)
            inputReady = true
            status = TerminalStatus("ws_ready", "", false)
        }
    }

    private fun cursor(value: IntArray) { if (!closed) input.cursor(value) }
    private fun diagnostic(code: String) {
        if (!closed && code == "NATIVE_RENDER_ERROR") {
            playback.close()
            inputReady = false
            status = TerminalStatus("demo_render_failed", "데모 터미널을 그리지 못했습니다.", false)
        }
    }
    private fun contextLost() {
        if (closed) return
        // The next size callback runs after the new renderer grid exists.
        surface.generation++
        playback.close()
        inputReady = false
    }

    fun select(value: Pane) {
        input.closeEditor()
        surface.generation++
        playback.close()
        pane = value
        input.piPane = value.agent == "pi"
        if (inputReady) playback.select(value)
    }

    override fun font(size: Int) = surface.setTerminalFontSize(size)
    fun setResumed(value: Boolean) {
        if (closed || value != paused) return
        paused = !value
        if (value) surface.onResume() else { input.closeEditor(); surface.onPause() }
    }
    fun close() {
        setResumed(false)
        closed = true
        surface.generation++
        playback.close()
    }
}
