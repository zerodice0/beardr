package io.github.zerodice0.beardr.ui

import android.app.Activity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.LinearLayout
import io.github.zerodice0.beardr.TerminalInputView
import io.github.zerodice0.beardr.TerminalKeyBar
import io.github.zerodice0.beardr.TerminalSurface
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.TerminalConnection

internal class TerminalScreen(
    private val activity: Activity, private val status: (String, String) -> Unit,
    private val record: (String) -> Unit,
) {
    private lateinit var view: LinearLayout
    private lateinit var surface: TerminalSurface
    private lateinit var input: TerminalInputView
    private lateinit var retry: Button
    private var open = false
    private var paused = false
    private val connection = TerminalConnection(object : TerminalConnection.Listener {
        override fun output(generation: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) =
            surface.receive(generation, bytes, snapshot, consume)

        override fun status(code: String, guidance: String, retry: Boolean) {
            this@TerminalScreen.retry.visibility = if (retry) View.VISIBLE else View.GONE
            this@TerminalScreen.status(code, guidance)
        }

        override fun invalidated(generation: Int) {
            surface.generation = generation
            // Discard preedit at detach without committing it into either session.
            input.closeEditor()
        }
    })

    fun open(gateway: Gateway, pane: Pane, back: () -> Unit, viewed: () -> Unit,
        initialFailure: ((String, String) -> Unit)?): LinearLayout {
        if (!::view.isInitialized) {
            surface = TerminalSurface(activity, { result ->
                input.cellSize = result.copyOfRange(2, 4)
                connection.resize(result[0], result[1])
            }, { input.cursor(it) }, { event ->
                record(event)
                if (event == "NATIVE_RENDER_ERROR") status(event, "네이티브 렌더러가 화면을 그리지 못했습니다.")
            })
            input = TerminalInputView(activity, surface, connection::text, connection::keys, connection::scroll)
            view = LinearLayout(activity).apply {
                orientation = LinearLayout.VERTICAL
                addView(Screens(activity).button("pane 목록", back))
                addView(input, LinearLayout.LayoutParams(-1, 0, 1f))
                addView(TerminalKeyBar(activity, input))
                retry = Screens(activity).button("다시 연결", connection::retry).apply { visibility = View.GONE }
                addView(retry)
            }
        }
        open = true
        connection.select(gateway, pane, viewed, initialFailure)
        return view
    }

    fun start() { connection.start() }
    fun foreground() { connection.setForeground(true) }
    fun background() { connection.setForeground(false) }

    fun close() {
        connection.clear()
        if (open) (view.parent as? ViewGroup)?.removeView(view)
        open = false
    }

    fun destroy() { close(); connection.destroy() }

    fun pause() {
        paused = true
        connection.setRendererReady(false)
        if (open) surface.onPause()
    }

    fun configurationChanged() { if (open) surface.configurationChanged() }

    fun resume() {
        if (paused && open) surface.onResume()
        paused = false
        connection.setRendererReady(true)
    }
}
