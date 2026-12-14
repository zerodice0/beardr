package io.github.zerodice0.beardr

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.res.Configuration
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.KeyEvent
import android.view.KeyboardShortcutGroup
import android.view.Menu
import android.view.MotionEvent
import android.view.Window
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.GatewayRoutes
import io.github.zerodice0.beardr.connection.GatewayFailure
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.HostRemoval
import io.github.zerodice0.beardr.connection.PANE_PREVIEW_CAPABILITY
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog
import io.github.zerodice0.beardr.connection.PaneRefresh
import io.github.zerodice0.beardr.connection.Pairing
import io.github.zerodice0.beardr.connection.PairingInput
import io.github.zerodice0.beardr.connection.QrResult
import io.github.zerodice0.beardr.connection.RecentPaneId
import io.github.zerodice0.beardr.connection.RecentPanes
import io.github.zerodice0.beardr.connection.SignedGatewayAuth
import io.github.zerodice0.beardr.connection.recentId
import io.github.zerodice0.beardr.connection.removeHostCredentials
import io.github.zerodice0.beardr.connection.LAN_ANDROID_VERSION_GUIDANCE
import io.github.zerodice0.beardr.connection.supportsLan
import io.github.zerodice0.beardr.demo.DemoScreen
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Diagnostics
import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.push.AndroidPush
import io.github.zerodice0.beardr.push.notificationPane
import io.github.zerodice0.beardr.push.viewedPane
import io.github.zerodice0.beardr.overview.AgentOverview
import io.github.zerodice0.beardr.overview.OverviewTarget
import io.github.zerodice0.beardr.connection.ApprovalSendGuard
import io.github.zerodice0.beardr.ui.OverviewPicker
import io.github.zerodice0.beardr.storage.CredentialCipher
import io.github.zerodice0.beardr.storage.DeferredPaneRestore
import io.github.zerodice0.beardr.storage.IdentityStore
import io.github.zerodice0.beardr.storage.StoredCredential
import io.github.zerodice0.beardr.storage.LastPane
import io.github.zerodice0.beardr.storage.launchPaneTarget
import io.github.zerodice0.beardr.ui.*
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal fun Window.interceptHerdrKeys(activeInput: () -> TerminalInputView?) {
    val previous = callback
    callback = object : Window.Callback by previous {
        override fun dispatchKeyEvent(event: KeyEvent): Boolean {
            // A hardware keyboard can send shortcuts before the first tap focuses the IME view.
            val input = activeInput()
            if (input != null && !input.isFocused && input.interceptHerdr(event)) return true
            return previous.dispatchKeyEvent(event)
        }

        // Kotlin delegation skips Java interface methods with default implementations.
        override fun onPointerCaptureChanged(hasCapture: Boolean) = previous.onPointerCaptureChanged(hasCapture)
        override fun onProvideKeyboardShortcuts(data: MutableList<KeyboardShortcutGroup>, menu: Menu?, deviceId: Int) =
            previous.onProvideKeyboardShortcuts(data, menu, deviceId)
    }
}

class MainActivity : ComponentActivity() {
    private enum class Route { FIRST, LOADING, HOSTS, ADD, SCAN, MANUAL, CONFIRM, HELP, DEMO, DIAGNOSIS, TERMINAL }
    private data class HostSelection(val target: HostIdentity, val recovery: HostIdentity?, val fromSettings: Boolean,
        val needsPairing: Boolean = false, val openOnSuccess: Boolean = !fromSettings)
    private val pairingPages = setOf(Route.ADD, Route.SCAN, Route.MANUAL, Route.CONFIRM, Route.HELP)

    private var route by mutableStateOf(Route.LOADING)
    private var settings by mutableStateOf(false)
    private var hostSelection by mutableStateOf<HostSelection?>(null)
    // Keep the live workbench mounted while the add-host screens cover it.
    private var setupRoute by mutableStateOf<Route?>(null)
    private val visibleRoute get() = setupRoute ?: route
    private var licenses by mutableStateOf(false)
    private var inlineImages by mutableStateOf(true)
    private var dialog by mutableStateOf<(@Composable () -> Unit)?>(null)
    private var removingHost by mutableStateOf(false)
    private var notice by mutableStateOf<Pair<String, String>?>(null)
    private var manualHost: HostIdentity? = null
    private var manualExternal = false
    private var pairing: PairingInput? = null
    private var pendingLaunch: Intent? = null
    private var started = false
    private var resumed by mutableStateOf(false)
    private val work = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var slots: TerminalSlots<TerminalScreen>
    private val terminal get() = slots.active.terminal
    private fun newTerminal() = TerminalScreen(this, diagnostics::record, keys::size, ::terminalLink, ::switchRoute) { syncViewing() }
    private var terminalImeInsets by mutableStateOf(TerminalImeInsets())

    private fun tracksTerminalIme() = route == Route.TERMINAL && !settings && setupRoute == null
    private lateinit var diagnostics: Diagnostics
    private lateinit var reporting: CrashReporting
    private var savedHosts by mutableStateOf(emptyList<HostIdentity>())
    private var launchTask: Job? = null
    private lateinit var store: IdentityStore
    private lateinit var push: AndroidPush
    private var pushPermissionHost: HostIdentity? = null
    private var pushPermitted by mutableStateOf(false)
    private var pushBusy by mutableStateOf(false)
    // The lint check concerns older FragmentActivity versions; this activity is a ComponentActivity.
    @SuppressLint("InvalidFragmentVersionForActivityResult")
    private val pushPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val host = pushPermissionHost
        pushPermissionHost = null
        pushPermitted = push.permitted()
        if (granted && host != null) changePush(host, true)
    }
    private lateinit var keys: KeyPreferences
    private val connection = HostConnection<Gateway>()
    private val gateway get() = connection.current
    private var currentHost: HostIdentity? = null
    private var catalog by mutableStateOf(PaneCatalog())
    private var paneRefresh: PaneRefresh? = null
    private val panePush = PanePushSelection()
    private var deferredRestore: DeferredPaneRestore? = null
    private var epoch = 0
    private var addAddress: HostIdentity? = null
    private val steps = mutableStateMapOf<Stage, Diagnostic>()
    private var running by mutableStateOf(false)
    private var ready by mutableStateOf(false)
    private var consent by mutableStateOf(CrashConsent.OFF)
    private var drawer by mutableStateOf(false)
    private var agentPicker by mutableStateOf(false)
    private val overview by lazy { AgentOverview.get(this) }
    private var overviewLookup: Job? = null
    private val widgetRowResume = WidgetRowTerminalResume()
    private var overviewRefresh by mutableIntStateOf(0)
    private var overviewError by mutableStateOf<String?>(null)
    private var selected: Pane?
        get() = slots.active.pane
        set(value) { slots.active.pane = value }
    private var closingPane = false
    private var commandOwner: PaneRefresh? = null
    private var choiceRevision = 0L
    private var recent by mutableStateOf(RecentPanes())
    private var viewing = emptyList<Pair<HostIdentity, RecentPaneId>>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(SystemBarStyle.dark(android.graphics.Color.TRANSPARENT), SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
        if (android.os.Build.VERSION.SDK_INT >= 29) window.isNavigationBarContrastEnforced = false
        store = IdentityStore(this)
        push = AndroidPush.get(this)
        push.start()
        keys = KeyPreferences(this)
        diagnostics = Diagnostics(applicationContext)
        work.launch(Dispatchers.IO) { runCatching { store.cleanSpikeCredentials() } }
        reporting = CrashReporting(applicationContext)
        runCatching { reporting.restore() }
        consent = reporting.consent
        slots = TerminalSlots(newTerminal())
        val preferences = getSharedPreferences("local_settings", MODE_PRIVATE)
        inlineImages = preferences.getBoolean("beardr.inline-images.v1", true)
        terminal.graphicsEnabled(inlineImages)
        if (preferences.contains("crash_consent") || preferences.getBoolean("crash_prompt_seen", false)) boot(intent)
        else {
            pendingLaunch = intent
            resetLaunchIntent()
            route = Route.FIRST
        }
        window.interceptHerdrKeys {
            if (route == Route.TERMINAL && selected != null && terminal.inputReady && resumed &&
                !drawer && !agentPicker && !settings && dialog == null) terminal.input else null
        }
        setContent { BeardrTheme { Content() } }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val content = findViewById<android.view.View>(android.R.id.content)
            val motion = TerminalImeAnimation<WindowInsetsAnimationCompat>()
            val ime = WindowInsetsCompat.Type.ime()
            ViewCompat.setWindowInsetsAnimationCallback(content,
                object : WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                    override fun onPrepare(animation: WindowInsetsAnimationCompat) {
                        if (animation.typeMask and ime == 0 || !tracksTerminalIme()) return
                        motion.prepare(animation, ViewCompat.getRootWindowInsets(content)?.getInsets(ime)?.bottom)
                        terminalImeInsets = motion.insets
                    }

                    override fun onStart(animation: WindowInsetsAnimationCompat,
                        bounds: WindowInsetsAnimationCompat.BoundsCompat): WindowInsetsAnimationCompat.BoundsCompat {
                        motion.start(animation)
                        terminalImeInsets = motion.insets
                        return bounds
                    }

                    override fun onProgress(insets: WindowInsetsCompat,
                        runningAnimations: MutableList<WindowInsetsAnimationCompat>): WindowInsetsCompat {
                        motion.progress(runningAnimations, insets.getInsets(ime).bottom)
                        terminalImeInsets = motion.insets
                        return insets
                    }

                    override fun onEnd(animation: WindowInsetsAnimationCompat) {
                        motion.end(animation)
                        terminalImeInsets = motion.insets
                    }
                })
            if (Build.VERSION.SDK_INT == Build.VERSION_CODES.R) {
                ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
                    // R can skip onEnd when cancelled before onStart. Let normal pre-draw start
                    // the animation first, then drop only the prepare that is still pending.
                    motion.pending?.let { pending ->
                        view.post {
                            motion.cancelPending(pending)
                            terminalImeInsets = motion.insets
                        }
                    }
                    ViewCompat.onApplyWindowInsets(view, insets)
                }
            }
        }
    }

    private fun resetLaunchIntent() {
        // Keep the launcher component and category without retaining incoming data or extras.
        setIntent(Intent.makeMainActivity(componentName))
    }

    private fun boot(launch: Intent) {
        navigate(Route.LOADING)
        launchTask?.cancel()
        launchTask = work.launch {
            savedHosts = withContext(Dispatchers.IO) { store.hosts() }
            if (AgentOverview.owns(launch)) {
                val entry = withContext(Dispatchers.IO) { overviewEntry(launch) }
                if (entry != null) {
                    showHosts()
                    handleOverviewLaunch(entry)
                    return@launch
                }
                // Ignore forged overview actions and continue the ordinary launcher restoration.
                resetLaunchIntent()
            }
            if (receiveLink(launch)) return@launch
            val (notification, remembered) = withContext(Dispatchers.IO) { push.tap(launch) to store.rememberedPane() }
            val target = launchPaneTarget(notification, remembered)
            if (notification != null) resetLaunchIntent()
            val host = target?.gateway(savedHosts)
            if (host != null) connect(host, null, restore = remembered, notification = notification) else showHosts()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (AgentOverview.owns(intent)) {
            if (intent.action == AgentOverview.ROW && route == Route.TERMINAL) {
                handleWarmWidgetRow(intent)
                return
            }
            work.launch {
                val entry = withContext(Dispatchers.IO) { overviewEntry(intent) } ?: return@launch
                if (route in setOf(Route.FIRST, Route.LOADING) || visibleRoute == Route.DEMO) {
                    if (route == Route.LOADING) boot(intent) else pendingLaunch = intent
                } else handleOverviewLaunch(entry)
            }
            return
        }
        if (visibleRoute == Route.DEMO) {
            // Keep the latest external request in memory without opening it during playback.
            if (intent.action == Intent.ACTION_VIEW || intent.action == AndroidPush.TAP) pendingLaunch = intent
            return
        }
        handleLaunch(intent)
    }

    private fun handleLaunch(intent: Intent) {
        if (route == Route.FIRST) pendingLaunch = intent
        else if (route == Route.LOADING) boot(intent)
        else if (AgentOverview.owns(intent)) work.launch {
            val entry = withContext(Dispatchers.IO) { overviewEntry(intent) } ?: return@launch
            handleOverviewLaunch(entry)
        }
        else {
            launchTask?.cancel()
            launchTask = work.launch {
                val target = panePush.resolveTap {
                    savedHosts = withContext(Dispatchers.IO) { store.hosts() }
                    if (receiveLink(intent)) return@resolveTap null
                    withContext(Dispatchers.IO) { push.tap(intent) }
                } ?: return@launch
                resetLaunchIntent()
                val host = target.gateway(savedHosts) ?: return@launch
                if (route == Route.TERMINAL && currentHost in routes().group(host)) {
                    endSetup()
                    panePush.pending = target
                    if (started) {
                        if (target.find(catalog.panes) != null) applyPendingPush()
                        else refreshPanes()
                    }
                } else connect(host, null, notification = target)
            }
        }
    }

    private fun showAgentOverview() {
        choiceRevision++
        endSetup()
        settings = false
        dialog = null
        terminal.closeEditor()
        overviewError = null
        agentPicker = true
        overviewRefresh++
    }

    private class OverviewEntry(val target: OverviewTarget?)

    private fun overviewEntry(intent: Intent): OverviewEntry? = when {
        overview.isListLaunch(intent) -> OverviewEntry(null)
        else -> overview.resolve(intent)?.let(::OverviewEntry)
    }

    private fun beginOverviewLaunch(): Boolean {
        resetLaunchIntent()
        if (removingHost) return false
        launchTask?.cancel()
        showAgentOverview()
        return true
    }

    private fun handleOverviewLaunch(entry: OverviewEntry) {
        if (!beginOverviewLaunch()) return
        overviewLookup?.cancel()
        if (entry.target != null) overviewLookup = work.launch { openOverviewTarget(entry.target) }
    }

    private fun handleWarmWidgetRow(intent: Intent) {
        // onResume can run while the widget token or the target catalog is still being checked.
        // Keep the renderer paused until the selected slot has changed or the request is rejected.
        val hold = widgetRowResume.hold()
        overviewLookup?.cancel()
        overviewLookup = work.launch {
            try {
                val target = withContext(Dispatchers.IO) { overview.resolve(intent) } ?: return@launch
                if (beginOverviewLaunch()) openOverviewTarget(target)
            } finally {
                if (widgetRowResume.release(hold) && resumed && !isDestroyed) resumeLiveTerminal()
            }
        }
    }

    private suspend fun openOverviewTarget(target: OverviewTarget) {
        if (removingHost || !agentPicker) return
        val ticket = ++choiceRevision
        val connectionEpoch = epoch
        val startedWall = System.currentTimeMillis()
        val startedAt = SystemClock.elapsedRealtime()
        val host = withContext(Dispatchers.IO) { overview.host(target) }
        fun current() = ticket == choiceRevision && connectionEpoch == epoch && agentPicker && !removingHost && !isDestroyed
        if (!current()) return
        if (host == null) {
            overviewError = "저장된 게이트웨이 또는 기기 등록이 바뀌었습니다."
            return
        }
        val job = kotlinx.coroutines.currentCoroutineContext()[Job]
        val guard = ApprovalSendGuard {
            if (job?.isActive != true || overview.host(target) != host) throw GatewayFailure("app_repair_required", "저장한 기기 등록이 바뀌었습니다.")
        }
        val candidate = Gateway(host, SignedGatewayAuth(host, store), expectedGatewayId = target.binding.gatewayId)
        var adopted = false
        try {
            val fresh = candidate.list(null, allowUnavailable = true, guard = guard) { }
            val pane = fresh.takeIf { candidate.gatewayId == target.binding.gatewayId }?.let(target::find)
            val active = gateway
            val (stillBound, reuse) = withContext(Dispatchers.IO) {
                val credential = store.load(host) as? StoredCredential.App
                val bound = overview.host(target) == host && credential?.let(candidate::usesCredential) == true
                bound to (bound && credential?.let { active?.usesCredential(it) } == true)
            }
            if (!current()) return
            if (pane == null || !stillBound) {
                overviewError = "최신 목록에서 같은 터미널을 확인하지 못했습니다. 목록을 새로고침하세요."
                overviewRefresh++
                return
            }
            if (!(reuse && route == Route.TERMINAL && currentHost == host)) {
                store.rememberGateway(host, candidate.gatewayId)
                push.refresh(host, recentCheckOk = true, connected = true)
            }
            overview.connected(host, candidate, fresh, startedWall)
            if (reuse && route == Route.TERMINAL && currentHost == host && active?.gatewayId == candidate.gatewayId) {
                catalog = fresh
                panePush.onExplicitChoice()
                deferredRestore = null
                showTerminal(pane, explicitChoice = true, exactIdentity = true)
            } else {
                navigate(Route.DIAGNOSIS)
                resetConnectionState()
                connection.replace { candidate }
                adopted = true
                currentHost = host
                running = false
                ready = true
                catalog = fresh
                enterWorkbench(null, null, startedAt, restoring = false, showPanel = false, exactPane = pane)
            }
            agentPicker = false
        } catch (error: kotlinx.coroutines.CancellationException) {
            throw error
        } catch (_: Exception) {
            if (current()) overviewError = "터미널 목록을 확인하지 못했습니다. 연결 상태를 확인하고 다시 시도하세요."
        } finally {
            if (!adopted) candidate.close()
        }
    }

    private fun receiveLink(intent: Intent): Boolean {
        if (intent.action != Intent.ACTION_VIEW) return false
        // Do not retain the original intent, even when it violates the address-only contract.
        resetLaunchIntent()
        val address = intent.dataString?.let(Pairing::addLink)
        if (address == null) {
            if (route != Route.TERMINAL) {
                if (route == Route.LOADING || (savedHosts.isEmpty() && route == Route.HOSTS)) showHosts()
                setStatus("address_invalid", "호스트 추가 링크가 올바르지 않습니다.")
            }
            return true
        }
        val go = { endSetup(); addAddress = address; showAdd() }
        if (route == Route.TERMINAL) {
            ask("외부에서 받은 주소", "${address.origin}\nPC의 herdr에서 beardr: Phone setup에 표시된 주소와 같을 때만 계속하세요. 계속하면 현재 터미널을 닫습니다.",
                "현재 터미널 유지", "호스트 추가", go)
        } else go()
        return true
    }

    private fun navigate(next: Route) {
        val inPairingForms = visibleRoute in pairingPages
        if (agentPicker) choiceRevision++
        agentPicker = false
        if (setupRoute != null && next in pairingPages) {
            setupRoute = next
        } else {
            endSetup()
            if (route == Route.TERMINAL && next != Route.TERMINAL) {
                gateway?.discardPaneChallenge()
                clearPaneRefresh()
                collapseSplit()
                terminal.close(); selected = null; drawer = false; agentPicker = false
                recent = RecentPanes()
            }
            route = next
        }
        if (next != Route.CONFIRM) pairing = null
        if (next != Route.DIAGNOSIS && !(inPairingForms && next in pairingPages)) hostSelection = null
        notice = null
        licenses = false
        settings = false
        dialog = null
        syncViewing()
    }

    private fun endSetup() {
        if (setupRoute == null) return
        setupRoute = null
        addAddress = null
        pairing = null
        notice = null
    }

    private fun clearConnection() {
        connection.close()
        resetConnectionState()
    }

    private fun resetConnectionState() {
        epoch++
        clearPaneRefresh()
        currentHost = null
        catalog = PaneCatalog()
    }

    private fun clearPaneRefresh() {
        paneRefresh?.close()
        paneRefresh = null
        closingPane = false
        commandOwner = null
        panePush.pending = null
        deferredRestore = null
    }

    private fun showHosts() {
        addAddress = null
        if (savedHosts.isEmpty()) showAdd() else { navigate(Route.HOSTS); clearConnection() }
    }

    private fun manageHost(host: HostIdentity) {
        dialog = {
            Modal({ if (!removingHost) dialog = null }) {
                Heading(host.origin, 15)
                if (host.fingerprint != null) {
                    Action("LAN 주소 변경", Modifier.fillMaxWidth(), enabled = !removingHost) { changeLanAddress(host) }
                    Seam()
                }
                Copy("호스트에서 이 기기의 등록을 해지하고, 이 앱에 저장한 자격을 삭제합니다.", color = Ink.dim)
                Seam()
                Action("삭제하고 다시 페어링", Modifier.fillMaxWidth(), enabled = !removingHost, destructive = true) {
                    forgetHost(host, true)
                }
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    Action("취소", enabled = !removingHost) { dialog = null }
                    Action("삭제", enabled = !removingHost) { forgetHost(host, false) }
                }
            }
        }
    }

    private fun changeLanAddress(host: HostIdentity) {
        dialog = {
            io.github.zerodice0.beardr.ui.LanAddressForm(host, { dialog = null }) { next ->
                dialog = {
                    Modal({ dialog = null }) {
                        var checked by remember(next) { mutableStateOf(false) }
                        Heading("새 LAN 주소 확인", 15)
                        Copy("${host.origin}\n→ ${next.origin}", size = 12, color = Ink.dim, mono = true)
                        Copy("PC의 herdr에서 beardr: Phone setup에 표시된 새 주소와 공개키 지문이 모두 일치할 때만 계속하세요.", color = Ink.dim)
                        Copy(checkNotNull(host.fingerprint), size = 12, color = Ink.dim, mono = true)
                        CheckLine("Phone setup의 주소와 지문이 일치합니다", checked) { checked = it }
                        Seam()
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Action("취소", Modifier.weight(1f)) { dialog = null }
                            Action("확인하고 연결", Modifier.weight(1f), primary = true, enabled = checked) {
                                dialog = null
                                connect(next, null, previousHost = host)
                            }
                        }
                    }
                }
            }
        }
    }

    private fun ask(title: String, body: String, cancel: String, confirm: String, proceed: () -> Unit) {
        if (route == Route.TERMINAL) terminal.closeEditor()
        dialog = {
            Modal({ dialog = null }) {
                Heading(title, 15)
                Copy(body, color = Ink.dim)
                Seam()
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Action(cancel, Modifier.weight(1f)) { dialog = null }
                    Action(confirm, Modifier.weight(1f), primary = true) { dialog = null; proceed() }
                }
            }
        }
    }

    private fun terminalLink(link: TerminalLink) {
        if (route != Route.TERMINAL || !resumed || dialog != null) return
        val host = link.confirmationHost
        if (host == null) {
            openTerminalUrl(link.url)
            return
        }
        terminal.closeEditor()
        confirmExternalUrl("다른 주소로 연결되는 링크", link.url, host)
    }

    private fun showPrivacyPolicy() {
        val url = BuildConfig.PRIVACY_POLICY_URL
        if (url.isNotEmpty()) confirmExternalUrl("개인정보처리방침", url, Uri.parse(url).host.orEmpty())
    }

    private fun confirmExternalUrl(title: String, url: String, host: String) {
        dialog = {
            Modal({ dialog = null }) {
                val cancelFocus = remember { FocusRequester() }
                LaunchedEffect(cancelFocus) { cancelFocus.requestFocus() }
                Heading(title, 15)
                Copy(host, size = 15, mono = true, weight = FontWeight.Bold)
                Copy(url, Modifier.heightIn(max = 120.dp).verticalScroll(rememberScrollState()),
                    color = Ink.dim, mono = true)
                Seam()
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Action("취소", Modifier.weight(1f).focusRequester(cancelFocus).focusProperties { canFocus = true },
                        primary = true) { dialog = null }
                    Action("열기", Modifier.weight(1f)) { dialog = null; openTerminalUrl(url) }
                }
            }
        }
    }

    private fun openTerminalUrl(url: String) {
        val local = TerminalLinks.localPage(url)
        if (local == null) { launchBrowser(url); return }
        val client = gateway ?: return
        val pane = selected
        if (pane?.host != "local" || local.isHttps || local.username.isNotEmpty() || local.password.isNotEmpty()) {
            setStatus("unsupported_local_page", "게이트웨이 PC의 HTTP 링크만 Tailscale 경로에서 열 수 있습니다.")
            return
        }
        work.launch {
            fun current() = resumed && route == Route.TERMINAL && gateway === client && selected == pane
            try {
                val target = client.localPage(local)
                if (current()) launchBrowser(target)
            } catch (error: kotlinx.coroutines.CancellationException) {
                throw error
            } catch (_: Exception) {
                if (current()) setStatus("local_page_unavailable", "호스트에서 허용한 포트와 Tailscale Serve 설정을 확인하세요.")
            }
        }
    }

    private fun launchBrowser(url: String) {
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)
        try { startActivity(intent) }
        catch (_: ActivityNotFoundException) { /* No installed app handles web URLs. */ }
        catch (_: SecurityException) { /* The system blocked this handler. */ }
    }

    private fun forgetHost(host: HostIdentity, pairAgain: Boolean) {
        if (removingHost) return
        removingHost = true
        val activeHost = currentHost
        val destination = hostRemovalDestination(host, activeHost, settings && route == Route.TERMINAL, pairAgain)
        val removingActiveHost = savedHostFor(host, listOfNotNull(activeHost)) != null
        if (removingActiveHost) {
            collapseSplit()
            terminal.close()
            clearConnection()
        }
        work.launch {
            val (result, updatedHosts) = try {
                withContext(NonCancellable + Dispatchers.IO) {
                    push.remove(host) {
                        removeHostCredentials(
                            revoke = { Gateway(host, SignedGatewayAuth(host, store)).use { it.revokeDevice() } },
                            remove = { store.remove(host) },
                        )
                    }.let { it to if (it == HostRemoval.LOCAL_FAILURE) null else store.hosts() }
                }
            } catch (_: Exception) {
                HostRemoval.LOCAL_FAILURE to null
            } finally {
                removingHost = false
                dialog = null
            }
            if (result == HostRemoval.LOCAL_FAILURE) {
                if (removingActiveHost) showHosts()
                setStatus("credential_store_failed", "기기 인증 정보를 삭제하지 못했습니다.")
                return@launch
            }
            savedHosts = checkNotNull(updatedHosts)
            overview.presentationChanged()
            when (destination) {
                HostRemovalDestination.KEEP_SETTINGS -> Unit
                HostRemovalDestination.PAIR_OVER_SETTINGS -> {
                    addHostFromSettings()
                    showManual(host, external = false)
                }
                HostRemovalDestination.OPEN_PAIRING -> {
                    endSetup()
                    showManual(host, external = false)
                    clearConnection()
                }
                HostRemovalDestination.OPEN_HOSTS -> showHosts()
            }
            if (result == HostRemoval.UNCONFIRMED) setStatus("app_revoke_unconfirmed",
                "호스트에 연결하지 못해 등록 해지를 확인하지 못했습니다. 앱의 자격은 삭제했습니다. 호스트의 기기 목록에서 이 기기를 해지하세요.")
        }
    }

    private fun showManual(prefill: HostIdentity?, external: Boolean) {
        manualHost = prefill; manualExternal = external
        navigate(Route.MANUAL)
    }

    private fun showAdd() {
        navigate(Route.ADD)
        if (setupRoute == null) clearConnection()
    }

    private fun addHostFromSettings() {
        addAddress = null
        setupRoute = Route.ADD
        showAdd()
    }

    private fun cancelSetup() {
        endSetup()
        showSettings()
    }

    private fun returnToHostSettings() {
        showHosts()
        if (route == Route.HOSTS) showSettings()
    }

    private fun showDemo() {
        launchTask?.cancel()
        navigate(Route.DEMO)
        clearConnection()
    }

    private fun exitDemo() {
        navigate(Route.ADD)
        if (resumed) {
            slots.visible.forEach { it.terminal.foreground() }
            resumeLiveTerminal()
        }
        val launch = pendingLaunch
        pendingLaunch = null
        launch?.let(::handleLaunch)
    }

    private fun requireLanSupport(host: HostIdentity): Boolean {
        if (host.fingerprint == null || supportsLan(Build.VERSION.SDK_INT)) return true
        setStatus("lan_android_version_unsupported", LAN_ANDROID_VERSION_GUIDANCE)
        return false
    }

    private fun confirm(input: PairingInput) {
        if (!requireLanSupport(input.host)) return
        pairing = input
        navigate(Route.CONFIRM)
    }

    private fun requestScan() {
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)) {
            setStatus("pairing_input_invalid", "카메라를 사용할 수 없습니다. 직접 입력으로 연결하세요.")
        } else if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) navigate(Route.SCAN)
        else cameraPermission.launch(Manifest.permission.CAMERA)
    }

    @SuppressLint("InvalidFragmentVersionForActivityResult")
    private val cameraPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (visibleRoute == Route.ADD) {
            if (granted) navigate(Route.SCAN)
            else setStatus("pairing_input_invalid", "카메라를 허용하지 않았습니다. 직접 입력으로 연결할 수 있습니다.")
        }
    }

    private fun scanResult(text: String) {
        if (visibleRoute != Route.SCAN) return
        when (val result = Pairing.classifyQr(text)) {
            is QrResult.Accepted -> confirm(result.input)
            QrResult.Legacy -> setStatus("pairing_qr_legacy", "이 QR 형식은 더 이상 지원하지 않습니다. 게이트웨이를 업데이트하세요.")
            QrResult.Invalid -> setStatus("pairing_input_invalid", "지원하지 않는 QR입니다. PC의 herdr에서 beardr: Phone setup을 열어 새 QR을 발급하세요.")
        }
    }

    private fun selectHost(host: HostIdentity, fromSettings: Boolean) {
        if (visibleRoute !in setOf(Route.TERMINAL, Route.HOSTS) || host !in savedHosts || (!fromSettings && host == currentHost)) return
        connectSelectedHost(HostSelection(host, recoveryHost(currentHost, host, savedHosts), fromSettings))
    }

    private fun submitPairing(input: PairingInput) {
        if (visibleRoute != Route.CONFIRM || pairing !== input) return
        val previousAttempt = hostSelection?.takeIf { it.needsPairing }
        val recovery = currentHost?.let { savedHostFor(it, savedHosts) } ?: previousAttempt?.recovery
        val selection = HostSelection(input.host, recovery,
            fromSettings = setupRoute != null || previousAttempt?.fromSettings == true, needsPairing = true, openOnSuccess = false)
        connect(input.host, input, selection = selection)
    }

    private fun retryConnection(selection: HostSelection) {
        if (route != Route.DIAGNOSIS || running || ready || hostSelection != selection) return
        if (selection.needsPairing) {
            // A pairing secret may have been consumed even when the response did not arrive.
            showAdd()
            hostSelection = selection
        } else connectSelectedHost(selection)
    }

    private fun connectSelectedHost(selection: HostSelection) = connect(selection.target, null, selection = selection)

    private fun connect(host: HostIdentity, input: PairingInput?, restore: LastPane? = null,
        previousHost: HostIdentity? = null, notification: LastPane? = null, selection: HostSelection? = null) {
        val attempts = if (input == null && previousHost == null) routes().attempts(host) else listOf(host)
        attemptConnection(attempts.first(), input, restore, previousHost, notification, selection,
            alternative = attempts.getOrNull(1), requireGatewayId = attempts.first() != host)
    }

    private fun routes() = GatewayRoutes(savedHosts, store::gatewayId)

    private fun switchRoute(): Boolean {
        if (route != Route.TERMINAL || visibleRoute != route || removingHost || settings || !started) return false
        val host = currentHost ?: return false
        val pane = selected ?: return false
        val alternative = routes().attempts(host).firstOrNull { it != host } ?: return false
        val restore = LastPane(CredentialCipher.id(host), pane.host, pane.id, exact = true)
        attemptConnection(alternative, null, restore, null, null, null, alternative = null, requireGatewayId = true, routeRestore = true)
        return true
    }

    private fun attemptConnection(host: HostIdentity, input: PairingInput?, restore: LastPane?,
        previousHost: HostIdentity?, notification: LastPane?, selection: HostSelection?,
        alternative: HostIdentity?, requireGatewayId: Boolean, routeRestore: Boolean = false) {
        if (removingHost || !requireLanSupport(host)) return
        val expected = if (input == null) store.gatewayId(host) else null
        if (requireGatewayId && expected == null) return
        val startedAt = SystemClock.elapsedRealtime()
        val startedWall = System.currentTimeMillis()
        val autoOpen = restore != null || notification != null
        endSetup()
        navigate(Route.DIAGNOSIS)
        hostSelection = selection
        resetConnectionState()
        val ticket = epoch
        steps.clear(); running = true; ready = false
        val client = connection.replace {
            Gateway(host, SignedGatewayAuth(host, store, previousHost = previousHost),
                expectedGatewayId = expected, routeRestore = routeRestore)
        }
        currentHost = host
        if (autoOpen && resumed && !TerminalFonts.isReady) {
            val appResources = applicationContext.resources
            work.launch(Dispatchers.IO) {
                TerminalFonts.prepareForOpen(appResources)
            }
        }
        fun active() = ticket == epoch && !isDestroyed && gateway === client
        work.launch {
            val result = runCatching {
                client.list(input) { entry -> runOnUiThread {
                    if (active()) {
                        val previous = steps[entry.stage]
                        if (entry.code != null || previous == null) {
                            steps[entry.stage] = entry
                            diagnostics.record(entry.code ?: "${entry.stage.name.lowercase()}_ok", entry.httpStatus)
                        }
                    }
                } }
            }
            val updatedHosts = if (input != null || previousHost != null) withContext(Dispatchers.IO) { store.hosts() } else null
            if (updatedHosts != null) savedHosts = updatedHosts
            runOnUiThread {
                if (!active()) return@runOnUiThread
                if (result.isFailure && alternative != null && client.retryAnotherRoute) {
                    attemptConnection(alternative, null, restore, null, notification, selection, null, requireGatewayId = true)
                    return@runOnUiThread
                }
                running = false; ready = result.isSuccess
                if (client.pairingCompleted) hostSelection = selection?.copy(needsPairing = false)
                catalog = result.getOrElse { PaneCatalog() }
                if (ready) {
                    store.rememberGateway(host, client.gatewayId)
                    overview.connected(host, client, catalog, startedWall)
                    push.refresh(host, recentCheckOk = true, connected = true)
                }
                when {
                    autoOpen && !ready -> {
                        val error = steps.values.lastOrNull { it.code != null }
                        showHosts()
                        if (error != null) setStatus(error.code!!, error.guidance.orEmpty())
                    }
                    autoOpen -> {
                        fun local(target: LastPane?) = target?.takeIf { it.gateway(routes().group(host)) != null }
                            ?.copy(gatewayId = CredentialCipher.id(host))
                        val remembered = local(restore) ?: store.rememberedPane(host)
                        enterWorkbench(remembered, local(notification), startedAt, restoring = true, routeRestore = routeRestore)
                    }
                    ready && selection?.openOnSuccess == true ->
                        enterWorkbench(store.rememberedPane(host), null, startedAt, restoring = false, showPanel = false)
                    else -> {
                        if (!ready) { connection.close(); currentHost = null }
                        if (client.oldRegistrationRevocationUnconfirmed) {
                            setStatus("app_revoke_unconfirmed", "기기 목록에서 이전 등록을 해지하세요")
                        }
                    }
                }
            }
        }
    }

    private fun openWorkbench() = enterWorkbench(store.rememberedPane(currentHost), null, SystemClock.elapsedRealtime(),
        restoring = false, showPanel = hostSelection?.fromSettings != true)

    private fun enterWorkbench(remembered: LastPane?, notification: LastPane?, startedAt: Long,
        restoring: Boolean, showPanel: Boolean = !restoring, routeRestore: Boolean = false, exactPane: Pane? = null) {
        if (route != Route.DIAGNOSIS) return
        val client = gateway ?: return
        val host = currentHost ?: return
        recent = store.recentPanes(host)
        val (target, pushed, restored, first) = initialPane(host, remembered, notification,
            if (exactPane == null) catalog.panes else listOf(exactPane))
        panePush.pending = notification?.takeIf { pushed == null }
        deferredRestore = target?.takeIf { pushed == null && it.hostId != "local" && !catalog.allows(it.hostId) }
            ?.let { DeferredPaneRestore(it, startedAt) }
        if (first == null) {
            navigate(Route.TERMINAL)
            drawer = true
        } else showTerminal(first, restoring = restoring && restored != null,
            openPanel = exactPane == null && (showPanel || restored == null), explicitChoice = exactPane != null,
            observerOnly = routeRestore, prefetchInitial = true, exactIdentity = exactPane != null)
        if (route != Route.TERMINAL) return

        paneRefresh = PaneRefresh(work, catalog, client) { next, freshPanes ->
            catalog = next
            slots.refresh(next)
            syncViewing()
            if (started) {
                applyPendingPush()
                deferredRestore?.take(if (freshPanes) next.panes else emptyList(), SystemClock.elapsedRealtime())
                    ?.let { showTerminal(it, updatePanels = false, focus = false, observerOnly = routeRestore) }
            }
        }.also { refresh ->
            refresh.observeCatalog = { confirmed, at, failureCode ->
                if (currentHost == host && gateway === client) {
                    overview.connected(host, client, confirmed, at, periodic = true, failureCode = failureCode)
                }
            }
            if (started) refresh.start(refreshNow = panePush.pending != null)
        }
        prefetchPaneChoice()
    }

    private fun runHerdrCommand(pane: Pane, action: HerdrAction) {
        val client = gateway?.takeIf { it.supportsHerdrCommands } ?: return
        val refresh = paneRefresh ?: return
        if (commandOwner != null || closingPane) {
            setStatus("command_in_progress", "앞서 요청한 작업이 끝날 때까지 기다려 주세요.")
            return
        }
        val origin = pane.commandTarget()
        if (!pane.canCommand() || origin.find(pane.host, catalog.visiblePanes) == null) {
            setStatus("command_target_changed", "대상이 바뀌었습니다. 목록에서 pane을 다시 확인하세요.")
            refresh.refresh()
            return
        }
        commandOwner = refresh
        val revision = choiceRevision
        work.launch {
            fun current() = route == Route.TERMINAL && gateway === client && paneRefresh === refresh &&
                revision == choiceRevision && resumed && !settings && !agentPicker && dialog == null
            try {
                val target = client.herdrCommand(pane, action)
                val next = refresh.reloadAfterCommand()
                if (!current()) return@launch
                val destination = next?.let { target.find(pane.host, it.visiblePanes) }
                if (destination == null || target.workspace != origin.workspace || origin.find(pane.host, next.visiblePanes) == null) {
                    setStatus("command_target_changed", "명령 결과를 목록에서 확인할 수 없습니다. pane을 다시 선택하세요.")
                } else {
                    notice = null
                    choosePane(destination)
                }
            } catch (error: kotlinx.coroutines.CancellationException) {
                throw error
            } catch (error: Exception) {
                if (current()) {
                    if (error is GatewayFailure) setStatus(error.code, error.guidance)
                    else setStatus("herdr_command_failed", "명령 결과를 확인하지 못했습니다. 목록을 먼저 확인하세요.")
                    // A write may have succeeded even if we lost its response. Do not reuse a pre-write poll.
                    if (action in setOf(HerdrAction.NEW_TAB, HerdrAction.SPLIT_RIGHT, HerdrAction.SPLIT_DOWN)) {
                        refresh.reloadAfterCommand()
                    } else refresh.refresh()
                }
            } finally {
                if (commandOwner === refresh) commandOwner = null
            }
        }
    }

    private fun closePane(target: CloseTarget) {
        val client = gateway?.takeIf { it.supportsPaneClose } ?: return
        val host = currentHost ?: return
        val refresh = paneRefresh ?: return
        if (closingPane || commandOwner != null) {
            setStatus("close_in_progress", "앞서 요청한 작업이 끝날 때까지 기다려 주세요.")
            return
        }
        if (!target.stillMatches(catalog.visiblePanes)) {
            setStatus("close_target_changed", "닫을 대상이 바뀌었습니다. 목록에서 대상을 다시 확인하세요.")
            refresh.refreshAfterClose()
            return
        }
        closingPane = true
        work.launch {
            fun current() = route == Route.TERMINAL && gateway === client && paneRefresh === refresh
            try {
                if (target.kind == CloseKind.PANE) client.closePane(target.pane)
                else client.closeTab(target.pane, target.members.map { it.terminal })
                val removed = target.members.map { it.identity }.toSet()
                if (current()) {
                    val other = slots.other
                    if (other?.pane?.identity in removed) collapseSplit()
                    if (selected?.identity in removed) {
                        val survivor = slots.other
                        if (survivor == null) terminal.close() else {
                            activateTerminal(survivor.terminal)
                            collapseSplit()
                        }
                    }
                }
                val remaining = store.forgetRecentPanes(host, target.members.map { it.recentId }.toSet())
                if (host == currentHost && route == Route.TERMINAL) recent = remaining
                if (current()) {
                    if (notice?.first == "close_in_progress") notice = null
                    catalog = refresh.forgetClosed(removed)
                    selected?.takeIf { it.identity in removed }?.let { closed ->
                        val opened = catalog.openAfterClose(closed) { replacement, focus ->
                            deferredRestore = null
                            showTerminal(replacement, updatePanels = false, focus = focus)
                        }
                        if (!opened) {
                            selected = null
                            drawer = true
                            prefetchPaneChoice()
                        }
                    }
                    val message = if (target.kind == CloseKind.PANE) "pane을 닫았습니다." else "탭을 닫았습니다."
                    Toast.makeText(this@MainActivity, message, Toast.LENGTH_SHORT).show()
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: GatewayFailure) {
                if (current()) setStatus(failure.code, failure.guidance)
            } catch (_: Exception) {
                if (current()) setStatus("close_failed", "닫기 결과를 확인하지 못했습니다. 목록에서 대상이 남아 있는지 확인하세요.")
            } finally {
                if (current()) {
                    closingPane = false
                    refresh.refreshAfterClose()
                }
            }
        }
    }

    private fun prefetchPaneChoice(): Job? {
        if (started && resumed && visibleRoute == Route.TERMINAL && !settings && (drawer || agentPicker)) {
            return gateway?.prefetchPaneChallenge()
        }
        return null
    }

    private fun closePaneChoice(closeDrawer: Boolean) {
        gateway?.discardPaneChallenge()
        if (closeDrawer) drawer = false else {
            choiceRevision++
            overviewLookup?.cancel()
            agentPicker = false
        }
    }

    private fun choosePane(pane: Pane) = choosePane(pane, explicitChoice = true)

    private fun choosePane(pane: Pane, explicitChoice: Boolean) {
        val latest = catalog.find(pane)?.takeIf { it.selectable } ?: return
        if (explicitChoice) panePush.onExplicitChoice()
        deferredRestore = null
        showTerminal(latest, explicitChoice = explicitChoice)
    }

    private fun splitPane(pane: Pane) {
        val client = gateway ?: return
        val next = catalog.find(pane) ?: return
        val config = resources.configuration
        if (!resumed || route != Route.TERMINAL || !canSplit(config.smallestScreenWidthDp, config.screenWidthDp)) return
        if (!slots.split(next, ::newTerminal)) return
        val screen = checkNotNull(slots.other).terminal
        choiceRevision++
        panePush.onExplicitChoice()
        deferredRestore = null
        client.discardPaneChallenge()
        drawer = false
        try {
            screen.setActive(false, inlineImages)
            screen.foreground()
            screen.resume()
            screen.open(client, next, viewed = {}, initialFailure = null, focus = false)
        } catch (_: LinkageError) {
            collapseSplit()
            setStatus("native_link", "네이티브 라이브러리를 불러오지 못했습니다.")
        } catch (_: Exception) {
            collapseSplit()
            setStatus("native_init", "두 번째 터미널을 열지 못했습니다.")
        }
    }

    private fun activateTerminal(target: WorkbenchTerminal, focus: Boolean = true, tapped: Boolean = false) {
        val previous = terminal
        val next = slots.other?.terminal?.takeIf { it === target } ?: return
        val keyboard = tapped || previous.input.isFocused
        choiceRevision++
        previous.setActive(false, inlineImages)
        slots.activate(next)
        next.setActive(true, inlineImages)
        if (focus) next.focusPane()
        if (keyboard && resumed && !settings && !drawer && !agentPicker && dialog == null) next.input.showKeyboard()
        syncViewing(revisit = true)
    }

    private fun collapseSplit() {
        slots.collapse()?.destroy() ?: return
        syncViewing()
    }

    private fun applyPendingPush() {
        panePush.take(catalog.panes)?.let { choosePane(it, explicitChoice = false) }
    }

    private fun showTerminal(pane: Pane, restoring: Boolean = false, openPanel: Boolean = false,
        updatePanels: Boolean = true, focus: Boolean = true, explicitChoice: Boolean = false,
        observerOnly: Boolean = false, prefetchInitial: Boolean = false, exactIdentity: Boolean = false) {
        val client = gateway ?: return
        val host = currentHost ?: return
        if (!pane.selectable) return
        choiceRevision++
        if (slots.other?.pane?.identity == pane.identity && (!exactIdentity || slots.other?.pane?.id == pane.id)) {
            activateTerminal(checkNotNull(slots.other).terminal, focus)
            client.discardPaneChallenge()
            if (updatePanels) { drawer = openPanel; agentPicker = false }
            return
        }
        val switching = selected?.terminal != pane.terminal || selected?.host != pane.host || exactIdentity && selected?.id != pane.id
        val menuTicket = if (explicitChoice && switching && resumed && (drawer || agentPicker)) client.selectPaneChallenge() else null
        if (menuTicket == null && updatePanels && !openPanel) client.discardPaneChallenge()
        val ticket = menuTicket ?: if (prefetchInitial && switching && started && resumed && terminal.awaitingSurface) {
            // This selection is final for the first open. Overlap only authentication, not the
            // upgrade or attach, with navigation and the first native grid layout.
            client.prefetchInitialPaneChallenge()
        } else null
        fun failure(code: String, guidance: String) {
            if (ticket != null) client.discardPaneChallenge(ticket)
            if (restoring) showHosts()
            setStatus(code, guidance)
        }
        try {
            if (route != Route.TERMINAL) navigate(Route.TERMINAL)
            if (switching) {
                selected = pane
                terminal.open(client, pane, viewed = { if (selected?.identity == pane.identity) store.remember(host, pane.host, pane.id) },
                    initialFailure = if (restoring) ::failure else null, focus = focus, ticket = ticket, observerOnly = observerOnly)
            } else {
                if (focus) terminal.focusPane()
                if (updatePanels) syncViewing(revisit = true)
            }
            if (updatePanels) {
                drawer = openPanel
                agentPicker = false
            }
        } catch (_: LinkageError) {
            collapseSplit()
            selected = null
            syncViewing()
            failure("native_link", "네이티브 라이브러리를 불러오지 못했습니다.")
        } catch (_: Exception) {
            collapseSplit()
            selected = null
            syncViewing()
            failure("native_init", "터미널을 열지 못했습니다.")
        }
    }

    private fun syncViewing(revisit: Boolean = false) {
        // The active pane comes last so it wins the recent and restore order.
        val panes = listOfNotNull(slots.other, slots.active).mapNotNull { slot ->
            viewedPane(slot.pane, resumed, visibleRoute == Route.TERMINAL, settings,
                displayed = slot.terminal.displayed, connected = slot.terminal.connected)
        }
        val host = currentHost
        push.viewing(host?.let { routes().notificationHost(it, push.status.value.keys) },
            panes.map(catalog::notificationPane), revisit)
        val next = if (host == null) emptyList() else panes.map { host to it.recentId }
        val previous = viewing
        if (next == previous && !revisit) return
        viewing = next

        fun remember(view: Pair<HostIdentity, RecentPaneId>) {
            val (gateway, id) = view
            val updated = store.rememberRecentPane(gateway, id)
            if (gateway == currentHost && route == Route.TERMINAL) recent = updated
        }
        // Refresh the timestamp on exit too: the pane may have stayed on screen for hours.
        (previous - next.toSet()).forEach(::remember)
        next.forEach(::remember)
        if (host != null && slots.other != null) {
            selected?.takeIf { it in panes }?.let { store.remember(host, it.host, it.id) }
        }
    }

    private fun refreshPanes() { paneRefresh?.refresh() }

    private fun showSettings() {
        choiceRevision++
        gateway?.discardPaneChallenge()
        terminal.closeEditor(); settings = true
        syncViewing()
    }

    private fun changeInlineImages(enabled: Boolean) {
        inlineImages = enabled
        getSharedPreferences("local_settings", MODE_PRIVATE).edit().putBoolean("beardr.inline-images.v1", enabled).apply()
        terminal.graphicsEnabled(enabled)
    }

    private fun changePush(host: HostIdentity, enabled: Boolean) {
        if (pushBusy) return
        if (enabled && Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            pushPermissionHost = host
            pushPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
            return
        }
        if (enabled && !push.permitted()) return
        pushBusy = true
        work.launch {
            try {
                withContext(NonCancellable + Dispatchers.IO) { if (enabled) push.enable(host) else push.disable(host) }
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                setStatus("push_settings_failed", "알림 설정을 바꾸지 못했습니다. 연결을 확인한 뒤 다시 시도하세요.")
            } finally { pushBusy = false }
        }
    }

    private fun changeCrashConsent(next: CrashConsent) {
        if (reporting.requiresRestart(next) || reporting.consent != CrashConsent.OFF && reporting.consent != next) {
            ask("크래시 보고 모드 변경", "변경을 적용하려면 앱을 종료한 뒤 다시 열어야 합니다. 계속할까요?",
                "취소", "변경하고 앱 종료") { applyCrashConsent(next) }
        } else applyCrashConsent(next)
    }

    private fun firstConsent(next: CrashConsent) {
        getSharedPreferences("local_settings", MODE_PRIVATE).edit().putBoolean("crash_prompt_seen", true).apply()
        val launch = pendingLaunch ?: Intent(Intent.ACTION_MAIN)
        pendingLaunch = null
        boot(launch)
        if (next != CrashConsent.OFF) applyCrashConsent(next)
    }

    private fun applyCrashConsent(next: CrashConsent) {
        when (reporting.change(next)) {
            CrashChange.FAILED -> setStatus("crash_reporting_failed", "크래시 보고 설정을 적용하지 못했습니다.")
            CrashChange.RESTART_REQUIRED -> {
                finishAffinity()
                android.os.Process.killProcess(android.os.Process.myPid())
            }
            CrashChange.APPLIED -> consent = reporting.consent
        }
    }

    private fun share() = startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).apply {
        type = "text/plain"
        putExtra(Intent.EXTRA_TEXT, diagnostics.report())
    }, "진단 정보 공유"))

    private fun setStatus(code: String, guidance: String) {
        val next = code to guidance
        if (notice != next) diagnostics.record(code)
        notice = next
    }

    private fun back() {
        when {
            removingHost -> Unit
            dialog != null -> dialog = null
            licenses -> licenses = false
            setupRoute == Route.ADD -> cancelSetup()
            setupRoute != null -> showAdd()
            settings -> { settings = false; syncViewing(); prefetchPaneChoice() }
            agentPicker -> closePaneChoice(closeDrawer = false)
            drawer -> closePaneChoice(closeDrawer = true)
            route == Route.TERMINAL && slots.other != null -> collapseSplit()
            route in setOf(Route.MANUAL, Route.CONFIRM, Route.HELP, Route.SCAN) -> showAdd()
            route == Route.FIRST -> firstConsent(CrashConsent.OFF)
            route == Route.DIAGNOSIS && hostSelection?.fromSettings == true -> returnToHostSettings()
            route == Route.ADD && hostSelection?.needsPairing == true -> navigate(Route.DIAGNOSIS)
            route == Route.ADD && savedHosts.isEmpty() -> finish()
            route == Route.HOSTS || route == Route.LOADING -> finish()
            else -> showHosts()
        }
    }

    @Composable
    private fun SetupContent(page: Route, notice: @Composable () -> Unit, privacyPolicy: (() -> Unit)?) {
        when (page) {
            Route.ADD -> HostAdd(savedHosts.isEmpty() && setupRoute == null, addAddress, ::requestScan,
                { showManual(addAddress, external = addAddress != null) }, { navigate(Route.HELP) }, ::showDemo, ::back,
                privacyPolicy = privacyPolicy, notice = notice)
            Route.SCAN -> ScanScreen(resumed, ::scanResult, {
                showAdd(); setStatus("pairing_input_invalid", "카메라를 열 수 없습니다. 직접 입력으로 연결하세요.")
            }, ::back, notice)
            Route.MANUAL -> ManualPair(manualHost, manualExternal, ::confirm, ::back, notice)
            Route.CONFIRM -> pairing?.let { input -> ConfirmPair(input, { submitPairing(input) }, ::back) }
            Route.HELP -> Install(::back)
            else -> Unit
        }
    }

    @OptIn(ExperimentalLayoutApi::class)
    @Composable
    private fun Content() {
        if (route == Route.DEMO) {
            DemoScreen(resumed, ::exitDemo)
            return
        }
        BackHandler(visibleRoute != Route.HOSTS || settings || agentPicker || dialog != null, ::back)
        LaunchedEffect(agentPicker, resumed, overviewRefresh) {
            if (agentPicker && resumed) overview.refreshForeground()
        }
        SideEffect { syncViewing() }
        val expiration = recent.nextExpiryAt
        val recentHost = currentHost
        LaunchedEffect(recentHost, expiration) {
            if (recentHost == null || expiration == null) return@LaunchedEffect
            while (true) {
                val remaining = expiration - System.currentTimeMillis()
                if (remaining <= 0L) break
                delay(remaining)
            }
            if (recentHost == currentHost && route == Route.TERMINAL) recent = store.recentPanes(recentHost)
        }
        val showNotice: @Composable () -> Unit = { notice?.let { Notice(it.first, it.second) } }
        val privacyPolicy = if (BuildConfig.PRIVACY_POLICY_URL.isNotEmpty()) ::showPrivacyPolicy else null
        val client = gateway
        val bindingHost = selected?.host
        val bindingScope = currentHost?.let { host -> bindingHost?.let { "${host.origin}:$it" } }
        // An attach starts before its capability refresh finishes. Observe the result independently.
        val capabilities = key(client) { client?.capabilities?.collectAsState()?.value }
        val herdrAvailable = capabilities?.herdrCommands == true
        // Previews are read only in the foreground, and only when this gateway offers them.
        val previewReader = remember(client, capabilities?.flags?.contains(PANE_PREVIEW_CAPABILITY) == true, resumed) {
            client?.takeIf { resumed && it.supportsPanePreview }?.let { gateway -> PanePreviewReader { gateway.readPanePreview(it) } }
        }
        val canReadHerdr = capabilities?.herdrKeys == true
        var herdrRefresh by remember(bindingScope) { mutableIntStateOf(0) }
        val herdr = remember(client, bindingScope, capabilities?.keyGeneration, herdrRefresh) { HerdrKeyCache() }
        LaunchedEffect(herdr, canReadHerdr, terminal.attachAttempt) {
            if (client != null && canReadHerdr && bindingHost != null) {
                herdr.load { client.readHerdrKeys(bindingHost) }
            }
        }
        val herdrKeys = herdr.keys.takeIf { canReadHerdr }
        val pi = KeyProfile.forPane(selected) == KeyProfile.PI
        var bindingPath by remember(bindingScope) { mutableStateOf(bindingScope?.let(keys::bindingPath).orEmpty()) }
        var refresh by remember(bindingScope) { mutableIntStateOf(0) }
        var handledRefresh by remember(bindingScope) { mutableIntStateOf(0) }
        val piAttach = terminal.attachAttempt?.takeIf {
            pi && it.pane.host == bindingHost && it.pane.terminal == selected?.terminal
        }
        var bindings by remember(client, bindingScope, pi) { mutableStateOf(PiBindings(loading = pi)) }
        LaunchedEffect(client, bindingScope, piAttach, refresh) {
            if (client == null || bindingHost == null || (piAttach == null && refresh == handledRefresh)) return@LaunchedEffect
            val automatic = refresh == handledRefresh
            handledRefresh = refresh
            bindings = PiBindings(loading = true, status = "호스트의 pi 키 설정을 읽는 중입니다.")
            if (automatic) {
                terminal.awaitPaneSignature()
                if (gateway !== client || terminal.attachAttempt !== piAttach || refresh != handledRefresh) return@LaunchedEffect
            }
            bindings = try {
                val contents = client.readKeybindings(bindingHost, bindingPath.ifBlank { null })
                PiBindings(parsePiBindings(contents), status = if (contents == null) "호스트에 키 설정 파일이 없어 pi 기본값을 씁니다."
                    else "호스트의 pi 키 설정을 읽었습니다.")
            } catch (error: kotlinx.coroutines.CancellationException) {
                throw error
            } catch (error: Exception) {
                val detail = (error as? GatewayFailure)?.guidance ?: "네트워크와 파일 형식(JSON 객체)을 확인하세요."
                val message = "호스트의 pi 키 설정을 읽지 못했습니다. $detail"
                PiBindings(error = message, status = message)
            }
        }
        val reloadBindings: ((String) -> Unit)? = if (bindingScope == null) null else { path ->
            keys.saveBindingPath(bindingScope, path)
            bindingPath = path
            refresh++
        }
        val trackIme = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && tracksTerminalIme()
        val ime = WindowInsets.ime
        val imeTarget = WindowInsets.imeAnimationTarget
        val bars = WindowInsets.systemBars.union(WindowInsets.displayCutout)
        val visibleIme = remember(ime) {
            object : WindowInsets by ime {
                override fun getBottom(density: Density) = terminalImeInsets.animatedBottom ?: ime.getBottom(density)
            }
        }
        val imeViewport: (Density) -> TerminalImeViewport = { density ->
            val barsBottom = bars.getBottom(density)
            val visible = (visibleIme.getBottom(density) - barsBottom).coerceAtLeast(0)
            val early = terminalImeInsets.targetReady
            val target = if (early) (imeTarget.getBottom(density) - barsBottom).coerceAtLeast(0) else visible
            TerminalImeViewport(visible, target, early)
        }
        val outerInsets = if (route == Route.TERMINAL) {
            val drawing = if (trackIme) bars.union(visibleIme) else WindowInsets.safeDrawing
            // Leave the top inset to the header of each surface, not the workbench frame.
            drawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)
        } else WindowInsets.safeDrawing
        Box(Modifier.fillMaxSize()) {
            val covering = setupRoute != null
            Box(Modifier.fillMaxSize().windowInsetsPadding(outerInsets).then(if (covering) Modifier.clearAndSetSemantics { } else if (trackIme) Modifier else Modifier.imePadding())) {
                when (route) {
                    Route.FIRST -> FirstConsent(reporting.available, ::firstConsent)
                    Route.LOADING -> Unit
                    Route.HOSTS -> HostList(savedHosts, { connect(it, null) }, ::manageHost, ::showAdd, ::showSettings, showNotice,
                        openOverview = ::showAgentOverview)
                    Route.ADD, Route.SCAN, Route.MANUAL, Route.CONFIRM, Route.HELP -> SetupContent(route, showNotice, privacyPolicy)
                    Route.DEMO -> Unit // Handled before constructing the real workbench state.
                    Route.DIAGNOSIS -> {
                        val selection = hostSelection
                        val failed = selection?.takeIf { !running && !ready }
                        val recovery = failed?.recovery?.let { savedHostFor(it, savedHosts) }
                        Diagnosis(steps, running, ready, ::openWorkbench, ::share, ::back, showNotice,
                            host = selection?.target,
                            retry = failed?.let { attempt -> { retryConnection(attempt) } },
                            recovery = recovery,
                            reconnect = {
                                if (route == Route.DIAGNOSIS && !running && !ready) {
                                    connectSelectedHost(HostSelection(it, null, fromSettings = false))
                                }
                            },
                            backLabel = if (selection?.fromSettings == true) "설정" else "호스트 목록")
                    }
                    Route.TERMINAL -> CompositionLocalProvider(LocalPanePreview provides previewReader) { Workbench(terminal, keys, selected,
                        recent.visible(selected, catalog.visiblePanes).filterNot { it.identity == slots.other?.pane?.identity },
                        catalog.visiblePanes, drawer && !settings && !covering, agentPicker && !settings && !covering,
                        toggleDrawer = {
                            terminal.closeEditor()
                            if (drawer) closePaneChoice(closeDrawer = true) else {
                                choiceRevision++
                                drawer = true
                                paneRefresh?.refreshMenu(prefetchPaneChoice())
                            }
                        }, closeDrawer = { closePaneChoice(closeDrawer = true) }, openAgents = {
                            showAgentOverview()
                            paneRefresh?.refreshMenu(prefetchPaneChoice())
                        }, closeAgents = { closePaneChoice(closeDrawer = false) }, choose = ::choosePane,
                        settings = ::showSettings, notice = showNotice,
                        split = SplitControls(slots.visible.map { it.terminal to it.pane }, ::splitPane,
                            { activateTerminal(it, tapped = true) }, ::collapseSplit),
                        bindings = bindings, covered = settings || covering || dialog != null, images = rememberImageAttachment(terminal, selected),
                        command = if (herdrAvailable) ::runHerdrCommand else null,
                        herdrKeys = herdrKeys, interceptHerdr = keys.interceptHerdr && resumed,
                        closePane = if (gateway?.supportsPaneClose == true) ::closePane else null,
                        closePreview = gateway?.takeIf { it.supportsClosePreview }?.let { it::previewClose },
                        hostPicker = HostPicker.forHosts(savedHosts, currentHost) { selectHost(it, fromSettings = false) },
                        manageHosts = { drawer = false; showSettings() }, imeViewport = imeViewport.takeIf { trackIme },
                        overviewPicker = { AgentOverviewContent() },
                        outputSearch = selected?.let { target ->
                            gateway?.takeIf { it.supportsOutputSearch }?.let { source ->
                                OutputSearch { query -> source.searchOutput(target, query) }
                            }
                        }) }
                }
                if (settings) Box(Modifier.fillMaxSize().background(Ink.bezel)) {
                    // Shield otherwise empty areas without consuming the page's own gestures.
                    Box(Modifier.matchParentSize().pointerInput(Unit) {
                        awaitPointerEventScope {
                            while (true) awaitPointerEvent().changes.forEach { it.consume() }
                        }
                    })
                    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))) {
                        if (licenses) LicenseScreen { licenses = false }
                        else SettingsScreen(keys, selected, reporting.available, consent, ::changeCrashConsent,
                            { licenses = true }, ::share, ::back, showNotice, inlineImages, terminal.graphicsMessage, ::changeInlineImages,
                            bindings, bindingPath, reloadBindings, push.available, pushPermitted,
                            push.status.collectAsState().value, savedHosts.map {
                                routes().notificationHost(it, push.status.value.keys)
                            }.distinct(), pushBusy, ::changePush,
                            privacyPolicy = privacyPolicy,
                            herdrKeys = herdrKeys, herdrAvailable = herdrAvailable,
                            readingHerdr = herdr.loading,
                            reloadHerdr = if (bindingHost != null && canReadHerdr) {
                                { herdrRefresh++ }
                            } else null,
                            hostActions = SettingsHostActions(savedHosts, currentHost, { selectHost(it, fromSettings = true) },
                                ::manageHost, ::addHostFromSettings))
                    }
                }
            }
            setupRoute?.let { page ->
                Box(Modifier.fillMaxSize().background(Ink.bezel)) {
                    Box(Modifier.matchParentSize().pointerInput(Unit) {
                        awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } }
                    })
                    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing).imePadding()) {
                        SetupContent(page, showNotice, privacyPolicy)
                    }
                }
            }
            if (agentPicker && route != Route.TERMINAL) AgentOverviewContent()
            dialog?.invoke()
        }
    }

    @Composable
    private fun AgentOverviewContent() {
        val view by overview.view.collectAsState()
        val host = currentHost.takeIf { route == Route.TERMINAL }
        val client = gateway.takeIf { host != null }
        val liveGroup = host?.let { client?.gatewayId ?: CredentialCipher.id(it) }
        OverviewPicker(view, liveGroup, if (client == null) emptyList() else catalog.visiblePanes, selected, choose = { target ->
            overviewError = null
            overviewLookup?.cancel()
            overviewLookup = work.launch { openOverviewTarget(target) }
        }, chooseLive = { pane ->
            if (host != null && client != null) {
                val revision = ++choiceRevision
                overviewError = null
                overviewLookup?.cancel()
                overviewLookup = work.launch {
                    val target = withContext(Dispatchers.IO) { runCatching { overview.target(host, client, pane) }.getOrNull() }
                    if (agentPicker && revision == choiceRevision && currentHost == host && gateway === client) {
                        if (target != null) openOverviewTarget(target)
                        else overviewError = "저장된 게이트웨이 또는 기기 등록이 바뀌었습니다."
                    }
                }
            }
        }, close = { closePaneChoice(closeDrawer = false) }, retry = {
            paneRefresh?.refresh()
            overviewRefresh++
        }, error = overviewError)
    }

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        // Drop touches only where another window covers the touch point, like filterTouchesWhenObscured.
        // Partially obscured windows (chat heads, recorders) would otherwise block these screens silently.
        val guarded = visibleRoute == Route.CONFIRM || route == Route.FIRST || settings || licenses
        if (guarded && event.flags and MotionEvent.FLAG_WINDOW_IS_OBSCURED != 0) return false
        return super.dispatchTouchEvent(event)
    }

    override fun onStart() {
        super.onStart()
        started = true
        if (route != Route.DEMO) slots.visible.forEach { it.terminal.foreground() }
        paneRefresh?.start()
    }

    override fun onStop() {
        started = false
        paneRefresh?.stop()
        if (route != Route.DEMO) slots.visible.forEach { it.terminal.background() }
        super.onStop()
    }
    override fun onPause() {
        resumed = false
        overviewLookup?.cancel()
        choiceRevision++
        syncViewing()
        gateway?.discardPaneChallenge()
        if (route != Route.DEMO) slots.visible.forEach { it.terminal.pause() }
        super.onPause()
    }
    override fun onResume() {
        super.onResume()
        if (route != Route.DEMO) {
            resumeLiveTerminal()
            pushPermitted = push.permitted()
        }
        resumed = true
        if (route != Route.DEMO) overview.requestRefresh()
        if (route == Route.TERMINAL) currentHost?.let { recent = store.recentPanes(it) }
        syncViewing()
        prefetchPaneChoice()
    }

    private fun resumeLiveTerminal() {
        widgetRowResume.whenReady { slots.visible.forEach { it.terminal.resume() } }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (!canSplit(newConfig.smallestScreenWidthDp, newConfig.screenWidthDp)) collapseSplit()
        if (route != Route.DEMO) slots.visible.forEach { it.terminal.configurationChanged() }
    }

    override fun onDestroy() { endSetup(); slots.visible.forEach { it.terminal.destroy() }; clearConnection(); work.cancel(); super.onDestroy() }

}

// Main-thread only. A superseded lookup must not restore the terminal during the next row lookup.
internal class WidgetRowTerminalResume {
    private var pending: Any? = null

    fun hold(): Any = Any().also { pending = it }

    fun release(hold: Any): Boolean {
        if (pending !== hold) return false
        pending = null
        return true
    }

    fun whenReady(resume: () -> Unit) {
        if (pending == null) resume()
    }
}

// Scoped to one gateway, host, capability generation and manual reload. Failed reads can retry on attach.
internal class HerdrKeyCache {
    var keys by mutableStateOf<HerdrKeys?>(null)
        private set
    var loading by mutableStateOf(false)
        private set

    suspend fun load(read: suspend () -> HerdrKeys?) {
        if (keys != null) return
        loading = true
        try {
            keys = read()
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            keys = null
        } finally {
            loading = false
        }
    }
}
