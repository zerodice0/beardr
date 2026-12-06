package io.github.zerodice0.beardr

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.res.Configuration
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowInsets
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import com.google.zxing.integration.android.IntentIntegrator
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.Pairing
import io.github.zerodice0.beardr.connection.PairingInput
import io.github.zerodice0.beardr.connection.QrResult
import io.github.zerodice0.beardr.connection.WebCookieAuth
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Diagnostics
import io.github.zerodice0.beardr.diagnostics.Stage
import io.github.zerodice0.beardr.storage.IdentityStore
import io.github.zerodice0.beardr.storage.LastPane
import io.github.zerodice0.beardr.storage.launchPaneTarget
import io.github.zerodice0.beardr.ui.CrashReporting
import io.github.zerodice0.beardr.ui.CrashConsent
import io.github.zerodice0.beardr.ui.CrashChange
import io.github.zerodice0.beardr.ui.Screens
import io.github.zerodice0.beardr.ui.TerminalScreen
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : Activity() {
    private enum class Page { HOSTS, ADD, MANUAL, CONFIRM, HELP, DIAGNOSIS, PANES, TERMINAL, SETTINGS }
    private var page = Page.HOSTS
    private val work = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var screens: Screens
    private lateinit var terminal: TerminalScreen
    private lateinit var diagnostics: Diagnostics
    private lateinit var reporting: CrashReporting
    private lateinit var store: IdentityStore
    private lateinit var status: TextView
    private lateinit var frame: FrameLayout
    private var gateway: Gateway? = null
    private var currentHost: HostIdentity? = null
    private var panes = emptyList<Pane>()
    private var epoch = 0
    private var addAddress: HostIdentity? = null
    private val steps = mutableMapOf<Stage, Diagnostic>()
    private var running = false
    private var ready = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        screens = Screens(this)
        store = IdentityStore(this)
        diagnostics = Diagnostics(applicationContext)
        work.launch(Dispatchers.IO) { runCatching { store.cleanSpikeCredentials() } }
        reporting = CrashReporting(applicationContext)
        runCatching { reporting.restore() }
        terminal = TerminalScreen(this, ::setStatus, { diagnostics.record(it) })
        status = screens.text("").apply { visibility = View.GONE; accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        frame = FrameLayout(this)
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            if (Build.VERSION.SDK_INT >= 30) setOnApplyWindowInsetsListener { view, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                val ime = insets.getInsets(WindowInsets.Type.ime())
                view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, ime.bottom))
                insets
            }
            addView(frame, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(status)
        })
        if (!receiveLink(intent)) {
            val hosts = store.hosts()
            val target = launchPaneTarget(notification = null, remembered = store.rememberedPane())
            val host = target?.gateway(hosts)
            when {
                host != null -> connect(host, null, target)
                hosts.isEmpty() -> showAdd()
                else -> showHosts()
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        receiveLink(intent)
    }

    private fun receiveLink(intent: Intent): Boolean {
        if (intent.action != Intent.ACTION_VIEW) return false
        // Do not retain the original intent, even when it violates the address-only contract.
        setIntent(Intent(Intent.ACTION_MAIN))
        val address = intent.dataString?.let(Pairing::addLink)
        if (address == null) {
            if (page != Page.TERMINAL) setStatus("address_invalid", "호스트 추가 링크가 올바르지 않습니다.")
            return page == Page.TERMINAL || frame.childCount > 0
        }
        val go = { addAddress = address; showAdd() }
        if (page == Page.TERMINAL) {
            val dialog = AlertDialog.Builder(this).setTitle("외부에서 받은 주소")
                .setMessage("${address.origin}\nPhone setup에 표시된 주소와 같을 때만 계속하세요. 계속하면 현재 터미널을 닫습니다.")
                .setNegativeButton("현재 터미널 유지", null).setPositiveButton("호스트 추가") { _, _ -> go() }.show()
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).filterTouchesWhenObscured = true
        } else go()
        return true
    }

    private fun render(next: Page, view: View) {
        if (page == Page.TERMINAL && next != Page.TERMINAL) terminal.close()
        page = next
        status.visibility = View.GONE
        frame.removeAllViews()
        frame.addView(view, FrameLayout.LayoutParams(-1, -1))
    }

    private fun clearConnection() {
        epoch++
        gateway?.close(); gateway = null; currentHost = null
        panes = emptyList()
    }

    private fun showHosts() {
        clearConnection()
        addAddress = null
        render(Page.HOSTS, screens.screen("호스트 목록") {
            val hosts = store.hosts()
            if (hosts.isEmpty()) addView(screens.text("아직 추가한 호스트가 없습니다."))
            hosts.forEach { host ->
                addView(screens.button(host.origin) { connect(host, null) })
                addView(screens.button("호스트 관리: ${host.origin}") { manageHost(host) })
            }
            addView(screens.button("호스트 추가", ::showAdd))
            addView(screens.button("설정", ::showSettings))
        })
    }

    private fun manageHost(host: HostIdentity) {
        AlertDialog.Builder(this).setTitle(host.origin)
            .setMessage("이 앱에 저장한 자격만 삭제합니다. 호스트에 등록된 기기를 해지하려면 호스트에서 삭제하세요.")
            .setNeutralButton("취소", null)
            .setNegativeButton("삭제") { _, _ -> forgetHost(host, false) }
            .setPositiveButton("삭제하고 다시 페어링") { _, _ -> forgetHost(host, true) }.show()
    }

    private fun forgetHost(host: HostIdentity, pairAgain: Boolean) = work.launch {
        val removed = withContext(Dispatchers.IO) { runCatching { store.remove(host) }.isSuccess }
        if (!removed) setStatus("credential_store_failed", "기기 인증 정보를 삭제하지 못했습니다.")
        else if (pairAgain) showManual(host, external = false)
        else showHosts()
    }

    private fun showManual(prefill: HostIdentity?, external: Boolean) {
        render(Page.MANUAL, screens.manual(prefill, external, ::confirm, ::showAdd))
    }

    private fun showAdd() {
        clearConnection()
        render(Page.ADD, screens.add(addAddress, ::requestScan, { prefill ->
            showManual(prefill, external = prefill != null)
        }, { render(Page.HELP, screens.help(::showAdd)) }, ::showHosts))
    }

    private fun confirm(input: PairingInput) {
        render(Page.CONFIRM, screens.confirm(input, { connect(input.host, input) }, ::showAdd))
    }

    private fun requestScan() {
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)) {
            setStatus("pairing_input_invalid", "카메라를 사용할 수 없습니다. 직접 입력으로 연결하세요.")
        } else if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) scan()
        else requestPermissions(arrayOf(Manifest.permission.CAMERA), CAMERA_REQUEST)
    }

    private fun scan() = IntentIntegrator(this).setDesiredBarcodeFormats(IntentIntegrator.QR_CODE)
        .setPrompt("Phone setup의 QR을 스캔하세요.").setBeepEnabled(false).setOrientationLocked(false).initiateScan()

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != CAMERA_REQUEST || page != Page.ADD) return
        if (grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED) scan()
        else setStatus("pairing_input_invalid", "카메라를 허용하지 않았습니다. 직접 입력으로 연결할 수 있습니다.")
    }

    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        val result = IntentIntegrator.parseActivityResult(requestCode, resultCode, data) ?: return
        val text = result.contents ?: return
        when (val result = Pairing.classifyQr(text)) {
            is QrResult.Accepted -> confirm(result.input)
            QrResult.Legacy -> setStatus("pairing_qr_legacy", "이 QR 형식은 더 이상 지원하지 않습니다. 게이트웨이를 업데이트하세요.")
            QrResult.Invalid -> setStatus("pairing_input_invalid", "지원하지 않는 QR입니다. 호스트의 Phone setup에서 새 QR을 발급하세요.")
        }
    }

    private fun connect(host: HostIdentity, input: PairingInput?, restore: LastPane? = null) {
        clearConnection()
        val ticket = epoch
        steps.clear(); running = true; ready = false
        val client = Gateway(host, WebCookieAuth(host, store))
        gateway = client
        currentHost = host
        showDiagnosis()
        work.launch {
            val result = runCatching {
                client.list(input) { entry -> runOnUiThread {
                    if (ticket == epoch && !isDestroyed) {
                        val previous = steps[entry.stage]
                        if (entry.code != null || previous == null) {
                            steps[entry.stage] = entry
                            diagnostics.record(entry.code ?: "${entry.stage.name.lowercase()}_ok", entry.httpStatus)
                            showDiagnosis()
                        }
                    }
                } }
            }
            runOnUiThread {
                if (ticket != epoch || isDestroyed) return@runOnUiThread
                running = false; ready = result.isSuccess
                panes = result.getOrDefault(emptyList())
                if (restore == null) {
                    if (!ready) { client.close(); gateway = null; currentHost = null }
                    showDiagnosis()
                } else if (!ready) {
                    val error = steps.values.lastOrNull { it.code != null }
                    showHosts()
                    if (error != null) setStatus(error.code!!, error.guidance.orEmpty())
                } else {
                    val pane = restore.select(panes)
                    if (pane == null) showPanes() else showTerminal(pane, restoring = true)
                }
            }
        }
    }

    private fun showDiagnosis() = render(Page.DIAGNOSIS, screens.diagnosis(steps, running, ready, ::showPanes, ::share, ::showHosts))

    private fun showPanes() = render(Page.PANES, screens.screen("pane 목록") {
        if (panes.isEmpty()) addView(screens.text("열린 pane이 없습니다."))
        panes.forEach { pane -> addView(screens.button(pane.label) { showTerminal(pane) }) }
        addView(screens.button("연결 진단", ::showDiagnosis))
        addView(screens.button("호스트 목록", ::showHosts))
    })

    private fun showTerminal(pane: Pane, restoring: Boolean = false) {
        val client = gateway ?: return
        val host = currentHost ?: return
        fun failure(code: String, guidance: String) {
            if (restoring) showHosts()
            setStatus(code, guidance)
        }
        try {
            render(Page.TERMINAL, terminal.open(client, pane, ::showPanes,
                viewed = { store.remember(host, pane.host, pane.id) },
                initialFailure = if (restoring) ::failure else null))
            terminal.start()
        } catch (_: LinkageError) {
            failure("native_link", "네이티브 라이브러리를 불러오지 못했습니다.")
        } catch (_: Exception) {
            failure("native_init", "터미널을 열지 못했습니다.")
        }
    }

    private fun showSettings(): Unit = render(Page.SETTINGS, screens.screen("설정") {
        addView(screens.text("크래시 보고는 기본적으로 꺼져 있습니다. 동의하면 Firebase에 크래시와 기기 정보를 보냅니다. 앱은 터미널 내용, 주소, 토큰을 보고에 직접 추가하지 않습니다."))
        if (!reporting.available) addView(screens.text("이 빌드에는 Firebase 설정이 없어 전송할 수 없습니다."))
        else {
            addView(screens.button(if (reporting.consent == CrashConsent.OFF) "동의하고 앱 크래시 보고 켜기" else "크래시 보고 모두 끄기") {
                changeCrashConsent(if (reporting.consent == CrashConsent.OFF) CrashConsent.MANAGED else CrashConsent.OFF)
            })
            addView(screens.text("네이티브 크래시 보고는 별도 동의가 필요합니다. 스택 등 프로세스 메모리 일부를 담은 미니덤프에 터미널 내용, 주소 또는 토큰이 섞일 수 있습니다."))
            if (reporting.consent != CrashConsent.OFF) addView(screens.button(
                if (reporting.consent == CrashConsent.NATIVE) "네이티브 크래시 보고 끄기" else "동의하고 네이티브 크래시 보고 켜기"
            ) { changeCrashConsent(if (reporting.consent == CrashConsent.NATIVE) CrashConsent.MANAGED else CrashConsent.NATIVE) })
        }
        addView(screens.button("진단 정보 공유", ::share))
        addView(screens.button("호스트 목록", ::showHosts))
    })

    private fun changeCrashConsent(consent: CrashConsent) {
        if (reporting.consent != CrashConsent.OFF && reporting.consent != consent) {
            val dialog = AlertDialog.Builder(this).setTitle("크래시 보고 모드 변경")
                .setMessage("변경을 적용하려면 앱을 종료한 뒤 다시 열어야 합니다. 계속할까요?")
                .setNegativeButton("취소", null)
                .setPositiveButton("변경하고 앱 종료") { _, _ -> applyCrashConsent(consent) }.show()
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).filterTouchesWhenObscured = true
        } else applyCrashConsent(consent)
    }

    private fun applyCrashConsent(consent: CrashConsent) {
        when (reporting.change(consent)) {
            CrashChange.FAILED -> setStatus("crash_reporting_failed", "크래시 보고 설정을 적용하지 못했습니다.")
            CrashChange.RESTART_REQUIRED -> {
                finishAffinity()
                android.os.Process.killProcess(android.os.Process.myPid())
            }
            CrashChange.APPLIED -> showSettings()
        }
    }

    private fun share() = startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).apply {
        type = "text/plain"
        putExtra(Intent.EXTRA_TEXT, diagnostics.report())
    }, "진단 정보 공유"))

    private fun setStatus(code: String, guidance: String) {
        status.text = "$guidance\n${code.lowercase()}"
        status.visibility = View.VISIBLE
        diagnostics.record(code)
    }

    @Deprecated("Activity back callback; required for supported pre-API 33 devices")
    override fun onBackPressed() {
        when (page) {
            Page.TERMINAL -> showPanes()
            Page.MANUAL, Page.CONFIRM, Page.HELP -> showAdd()
            Page.HOSTS -> super.onBackPressed()
            else -> showHosts()
        }
    }

    override fun onStart() { super.onStart(); terminal.foreground() }
    override fun onStop() { terminal.background(); super.onStop() }
    override fun onPause() { terminal.pause(); super.onPause() }
    override fun onResume() { super.onResume(); terminal.resume() }
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        // Keep the live GLSurfaceView, its native terminal and composing editor attached.
        // The fixed dark programmatic UI has no alternate layouts for these configurations.
        frame.requestLayout()
        terminal.configurationChanged()
    }

    override fun onDestroy() { terminal.destroy(); clearConnection(); work.cancel(); super.onDestroy() }

    private companion object { const val CAMERA_REQUEST = 50 }
}
