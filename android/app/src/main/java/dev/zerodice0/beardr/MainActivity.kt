package dev.zerodice0.beardr

import android.Manifest
import android.app.Activity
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
import dev.zerodice0.beardr.connection.Gateway
import dev.zerodice0.beardr.connection.HostIdentity
import dev.zerodice0.beardr.connection.Pane
import dev.zerodice0.beardr.connection.Pairing
import dev.zerodice0.beardr.connection.WebCookieAuth
import dev.zerodice0.beardr.diagnostics.Diagnostic
import dev.zerodice0.beardr.diagnostics.Diagnostics
import dev.zerodice0.beardr.diagnostics.Stage
import dev.zerodice0.beardr.storage.IdentityStore
import dev.zerodice0.beardr.ui.CrashReporting
import dev.zerodice0.beardr.ui.Screens
import dev.zerodice0.beardr.ui.TerminalScreen
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private enum class Page { HOSTS, ADD, MANUAL, CONFIRM, HELP, DIAGNOSIS, PANES, TERMINAL, SETTINGS }
    private var page = Page.HOSTS
    private val work = Executors.newSingleThreadExecutor()
    private lateinit var screens: Screens
    private lateinit var terminal: TerminalScreen
    private lateinit var diagnostics: Diagnostics
    private lateinit var reporting: CrashReporting
    private lateinit var store: IdentityStore
    private lateinit var status: TextView
    private lateinit var frame: FrameLayout
    private var gateway: Gateway? = null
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
        reporting = CrashReporting(applicationContext)
        runCatching { reporting.restore() }
        terminal = TerminalScreen(this, ::setStatus, diagnostics::record)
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
            if (store.hosts().isEmpty()) showAdd() else showHosts()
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
        addAddress = intent.dataString?.let(Pairing::addLink)
        showAdd()
        if (addAddress == null) setStatus("address_invalid", "호스트 추가 링크가 올바르지 않습니다.")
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
        gateway?.close(); gateway = null
        panes = emptyList()
    }

    private fun showHosts() {
        clearConnection()
        addAddress = null
        render(Page.HOSTS, screens.screen("호스트 목록") {
            val hosts = store.hosts()
            if (hosts.isEmpty()) addView(screens.text("아직 추가한 호스트가 없습니다."))
            hosts.forEach { host -> addView(screens.button(host.origin) { connect(host, null) }) }
            addView(screens.button("호스트 추가", ::showAdd))
            addView(screens.button("설정", ::showSettings))
        })
    }

    private fun showAdd() {
        clearConnection()
        render(Page.ADD, screens.add(addAddress, ::requestScan, { prefill ->
            render(Page.MANUAL, screens.manual(prefill, ::confirm, ::showAdd))
        }, { render(Page.HELP, screens.help(::showAdd)) }, ::showHosts))
    }

    private fun confirm(input: dev.zerodice0.beardr.connection.PairingInput) {
        render(Page.CONFIRM, screens.confirm(input, { connect(input.host, input.secret) }, ::showAdd))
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
        val input = Pairing.scan(text)
        if (input != null) confirm(input)
        else {
            showAdd()
            setStatus("pairing_input_invalid", "지원하지 않는 QR입니다. 호스트의 Phone setup에서 새 QR을 발급하세요.")
        }
    }

    private fun connect(host: HostIdentity, secret: String?) {
        clearConnection()
        val ticket = epoch
        steps.clear(); running = true; ready = false
        val client = Gateway(host, WebCookieAuth(host, store))
        gateway = client
        showDiagnosis()
        work.execute {
            val result = runCatching {
                client.list(secret) { entry -> runOnUiThread {
                    if (ticket == epoch && !isDestroyed) {
                        val previous = steps[entry.stage]
                        if (entry.code != null || previous == null) {
                            steps[entry.stage] = entry
                            diagnostics.record(entry.code ?: "${entry.stage.name.lowercase()}_ok")
                            showDiagnosis()
                        }
                    }
                } }
            }
            runOnUiThread {
                if (ticket != epoch || isDestroyed) return@runOnUiThread
                running = false; ready = result.isSuccess
                panes = result.getOrDefault(emptyList())
                if (!ready) { client.close(); gateway = null }
                showDiagnosis()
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

    private fun showTerminal(pane: Pane) {
        val client = gateway ?: return
        try {
            render(Page.TERMINAL, terminal.open(client, pane, ::showPanes))
            terminal.start()
        } catch (_: LinkageError) {
            setStatus("native_link", "네이티브 라이브러리를 불러오지 못했습니다.")
        } catch (_: Exception) {
            setStatus("native_init", "터미널을 열지 못했습니다.")
        }
    }

    private fun showSettings(): Unit = render(Page.SETTINGS, screens.screen("설정") {
        addView(screens.text("크래시 보고는 기본적으로 꺼져 있습니다. 켜면 Firebase Crashlytics에 크래시와 기기 정보가 전송됩니다. 앱은 터미널 내용, 호스트 주소, 토큰을 보고에 추가하지 않습니다."))
        if (!reporting.available) addView(screens.text("이 빌드에는 Firebase 설정이 없어 전송할 수 없습니다."))
        else addView(screens.button(if (reporting.enabled) "크래시 보고 끄기" else "동의하고 크래시 보고 켜기") {
            val saved = reporting.setEnabled(!reporting.enabled)
            showSettings()
            if (!saved) setStatus("connection_failed", "크래시 보고 설정을 적용하지 못했습니다.")
        })
        addView(screens.button("진단 정보 공유", ::share))
        addView(screens.button("호스트 목록", ::showHosts))
    })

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

    override fun onPause() { terminal.pause(); super.onPause() }
    override fun onResume() { super.onResume(); terminal.resume() }
    override fun onDestroy() { terminal.close(); clearConnection(); work.shutdownNow(); super.onDestroy() }

    private companion object { const val CAMERA_REQUEST = 50 }
}
