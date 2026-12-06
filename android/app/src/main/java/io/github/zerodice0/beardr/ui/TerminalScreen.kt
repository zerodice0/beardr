package io.github.zerodice0.beardr.ui

import android.app.Activity
import android.widget.LinearLayout
import android.widget.Button
import android.view.View
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import io.github.zerodice0.beardr.TerminalInputView
import io.github.zerodice0.beardr.TerminalKeyBar
import io.github.zerodice0.beardr.TerminalSurface
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.Pane

internal class TerminalScreen(
    private val activity: Activity, private val status: (String, String) -> Unit,
    private val record: (String) -> Unit,
) {
    private lateinit var view: LinearLayout
    private lateinit var surface: TerminalSurface
    private lateinit var input: TerminalInputView
    private var gateway: Gateway? = null
    private var pane: Pane? = null
    private var session: Gateway.Session? = null
    private var size: IntArray? = null
    private var generation = 0
    private var paused = false
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var attaching: Job? = null
    private lateinit var retry: Button

    fun open(gateway: Gateway, pane: Pane, back: () -> Unit): LinearLayout {
        if (!::view.isInitialized) {
            surface = TerminalSurface(activity, { result ->
                size = result
                input.cellSize = result.copyOfRange(2, 4)
                if (!start()) session?.resize(result[0], result[1])
            }, { input.cursor(it) }, { event ->
                record(event)
                if (event == "NATIVE_RENDER_ERROR") status(event, "네이티브 렌더러가 화면을 그리지 못했습니다.")
            })
            input = TerminalInputView(activity, surface, { session?.text(it) }, { session?.keys(it) },
                { steps, col, row -> size?.let { session?.scroll(steps, col.coerceIn(0, it[0] - 1), row.coerceIn(0, it[1] - 1)) } })
            view = LinearLayout(activity).apply {
                orientation = LinearLayout.VERTICAL
                addView(Screens(activity).button("pane 목록", back))
                addView(input, LinearLayout.LayoutParams(-1, 0, 1f))
                addView(TerminalKeyBar(activity, input))
                retry = Screens(activity).button("다시 연결") {
                    generation++
                    session?.close(); session = null
                    start()
                }.apply { visibility = View.GONE }
                addView(retry)
            }
        }
        this.gateway = gateway; this.pane = pane
        return view
    }

    fun start(): Boolean {
        if (paused || session != null || attaching?.isActive == true) return false
        val (cols, rows) = size ?: return false
        val pane = pane ?: return false
        val gateway = gateway ?: return false
        val ticket = generation
        surface.generation = ticket
        retry.visibility = View.GONE
        attaching = scope.launch {
            try {
                session = gateway.attach(pane, cols, rows, object : Gateway.Session.Callbacks {
            override fun output(bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
                surface.receive(ticket, bytes, snapshot, consume)
            }
            override fun status(code: String, guidance: String) = activity.runOnUiThread {
                        if (generation == ticket && !activity.isDestroyed) {
                            this@TerminalScreen.status(code, guidance)
                            if (session?.isClosed() == true) retry.visibility = View.VISIBLE
                        }
                    }
                })
                val (latestCols, latestRows) = size ?: return@launch
                session?.resize(latestCols, latestRows)
                if (session?.isClosed() == true) retry.visibility = View.VISIBLE
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                retry.visibility = View.VISIBLE
                status("ws_connect", "웹소켓에 연결하지 못했습니다.")
            }
        }
        return true
    }

    private fun disconnect() {
        generation++
        if (::surface.isInitialized) surface.generation = generation
        if (::input.isInitialized) input.closeEditor()
        attaching?.cancel(); attaching = null
        session?.close(); session = null
    }

    fun close() {
        disconnect()
        gateway = null; pane = null
        // A detached GLSurfaceView re-creates its GL thread when attached again.
        viewOrNull()?.let { (it.parent as? android.view.ViewGroup)?.removeView(it) }
    }

    private fun viewOrNull() = if (::view.isInitialized) view else null
    fun pause() {
        paused = true
        if (::surface.isInitialized && pane != null) surface.onPause()
    }
    fun configurationChanged() {
        if (::surface.isInitialized && pane != null) surface.configurationChanged()
    }
    fun resume() {
        if (paused && ::surface.isInitialized && pane != null) surface.onResume()
        paused = false
        start()
    }
}
