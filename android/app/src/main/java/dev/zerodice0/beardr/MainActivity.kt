package dev.zerodice0.beardr

import android.app.Activity
import android.app.AlertDialog
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.text.InputType
import android.view.View
import android.view.WindowInsets
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private val work = Executors.newSingleThreadExecutor()
    private val logs = ArrayDeque<String>()
    private lateinit var status: TextView
    private lateinit var frame: FrameLayout
    private lateinit var form: LinearLayout
    private lateinit var paneList: LinearLayout
    private lateinit var terminal: LinearLayout
    private lateinit var surface: TerminalSurface
    private lateinit var input: TerminalInputView
    private lateinit var store: IdentityStore
    private var gateway: Gateway? = null
    private var session: Gateway.Session? = null
    private var pending: Pane? = null
    private var current: Pane? = null
    private var size: IntArray? = null
    private var epoch = 0
    private var paused = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        store = IdentityStore(this)
        val root = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; isFocusableInTouchMode = true }
        val top = LinearLayout(this)
        val connect = button("연결") { showForm() }
        val panes = button("Pane") { if (gateway != null) showPanes() }
        val log = button("로그") { showLogs() }
        top.addView(connect); top.addView(panes); top.addView(log)
        root.addView(top)
        status = TextView(this).apply { setPadding(dp(10), dp(3), dp(10), dp(4)) }
        root.addView(status)
        frame = FrameLayout(this)
        root.addView(frame, LinearLayout.LayoutParams(-1, 0, 1f))
        val address = EditText(this).apply { hint = "HTTPS 게이트웨이 주소"; setSingleLine(); inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI }
        val code = EditText(this).apply { hint = "페어링 코드"; setSingleLine(); inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD; isSaveEnabled = false }
        form = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(10), dp(8), dp(10), 0)
            addView(address); addView(code)
            addView(button("연결 및 pane 목록 불러오기") {
                val url = address.text.toString()
                val pairing = code.text.toString()
                code.text.clear()
                getSystemService(InputMethodManager::class.java).hideSoftInputFromWindow(address.windowToken, 0)
                connect(url, pairing)
            })
        }
        paneList = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        frame.addView(ScrollView(this).apply { addView(paneList); visibility = View.GONE }, FrameLayout.LayoutParams(-1, -1))
        frame.addView(form, FrameLayout.LayoutParams(-1, -1))
        setContentView(root)
        root.requestFocus()
        if (Build.VERSION.SDK_INT >= 30) {
            root.setOnApplyWindowInsetsListener { view, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                val ime = insets.getInsets(WindowInsets.Type.ime())
                view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, ime.bottom))
                insets
            }
        }
        setStatus("IDLE", "게이트웨이 주소와 페어링 코드를 입력하세요.")
        if (BuildConfig.DEBUG) intent.getStringExtra("spikeAddress")?.let { address.setText(it) }
    }

    private fun connect(address: String, code: String) {
        resetSession()
        gateway?.close(); gateway = null
        val ticket = epoch
        setStatus("CONNECTING", "게이트웨이에 연결 중입니다.")
        work.execute {
            var candidate: Gateway? = null
            try {
                val client = Gateway(address, store)
                candidate = client
                val panes = client.list(code)
                runOnUiThread {
                    if (ticket != epoch || isDestroyed) { client.close(); return@runOnUiThread }
                    gateway = client
                    paneList.removeAllViews()
                    panes.forEach { pane -> paneList.addView(button(pane.label) { showTerminal(pane) }) }
                    setStatus("PANES_READY", "pane ${panes.size}개")
                    showPanes()
                }
            } catch (failure: GatewayFailure) {
                candidate?.close()
                runOnUiThread { if (ticket == epoch && !isDestroyed) setStatus(failure.code, failure.guidance) }
            } catch (_: Exception) {
                candidate?.close()
                runOnUiThread { if (ticket == epoch && !isDestroyed) setStatus("CONNECT_FAILED", "연결 정보를 읽지 못했습니다.") }
            }
        }
    }

    private fun showPanes() {
        resetSession()
        form.visibility = View.GONE
        (paneList.parent as View).visibility = View.VISIBLE
        if (::terminal.isInitialized) terminal.visibility = View.GONE
    }
    private fun showForm() {
        resetSession()
        form.visibility = View.VISIBLE
        (paneList.parent as View).visibility = View.GONE
        if (::terminal.isInitialized) terminal.visibility = View.GONE
        setStatus("IDLE", "게이트웨이 주소와 페어링 코드를 입력하세요.")
    }
    private fun showTerminal(pane: Pane) {
        resetSession()
        if (!::surface.isInitialized) {
            try {
                surface = TerminalSurface(this, { result ->
                    size = result
                    input.cellSize = result.copyOfRange(2, 4)
                    if (!startTerminal()) session?.resize(result[0], result[1])
                }, { input.cursor(it) }, { line ->
                    record(line)
                    if (line == "NATIVE_RENDER_ERROR") setStatus(line, "네이티브 렌더러가 화면을 그리지 못했습니다.")
                })
            } catch (_: LinkageError) {
                setStatus("NATIVE_LINK", "네이티브 라이브러리를 불러오지 못했습니다.")
                return
            } catch (_: Exception) {
                setStatus("NATIVE_INIT", "네이티브 글꼴을 불러오지 못했습니다.")
                return
            }
            input = TerminalInputView(this, surface, { session?.text(it) }, { session?.keys(it) },
                { steps, col, row -> size?.let { session?.scroll(steps, col.coerceIn(0, it[0] - 1), row.coerceIn(0, it[1] - 1)) } })
            terminal = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                addView(input, LinearLayout.LayoutParams(-1, 0, 1f))
                addView(TerminalKeyBar(this@MainActivity, input))
            }
            frame.addView(terminal, FrameLayout.LayoutParams(-1, -1))
        }
        form.visibility = View.GONE
        (paneList.parent as View).visibility = View.GONE
        terminal.visibility = View.VISIBLE
        current = pane
        pending = pane
        setStatus("WS_ATTACH", "터미널에 연결 중입니다.")
        startTerminal()
    }
    private fun startTerminal(): Boolean {
        val pane = pending ?: return false
        val (cols, rows) = size ?: return false
        val client = gateway ?: return false
        pending = null
        val ticket = epoch
        surface.generation = ticket
        session = client.attach(pane, cols, rows, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
                surface.receive(ticket, bytes, snapshot, consume)
            }
            override fun status(code: String, guidance: String) = runOnUiThread {
                if (ticket == epoch && !isDestroyed) setStatus(code, guidance)
            }
        })
        return true
    }
    private fun resetSession() {
        epoch++
        pending = null; current = null
        if (::surface.isInitialized) surface.generation = epoch
        if (::input.isInitialized) input.closeEditor()
        session?.close(); session = null
    }
    override fun onPause() {
        super.onPause()
        if (::surface.isInitialized) {
            if (current != null) {
                epoch++
                surface.generation = epoch
                session?.close(); session = null
                pending = current
            }
            surface.onPause()
        }
        paused = true
    }
    override fun onResume() {
        super.onResume()
        if (paused && ::surface.isInitialized) { surface.onResume(); startTerminal() }
        paused = false
    }
    override fun onDestroy() {
        resetSession(); gateway?.close(); work.shutdownNow()
        super.onDestroy()
    }
    private fun setStatus(code: String, guidance: String) { status.text = "$guidance\n$code"; record(code) }
    private fun record(event: String) {
        if (logs.size == 128) logs.removeFirst()
        logs.addLast("${SystemClock.elapsedRealtime()} $event")
        if (BuildConfig.DEBUG) android.util.Log.i("beardr-spike", event)
    }
    private fun showLogs() { AlertDialog.Builder(this).setTitle("연결 로그").setMessage(logs.joinToString("\n")).setPositiveButton("닫기", null).show() }
    private fun button(label: String, action: () -> Unit) = Button(this).apply { text = label; isAllCaps = false; setOnClickListener { action() } }
    private fun dp(value: Int) = (value * resources.displayMetrics.density + 0.5f).toInt()
}
