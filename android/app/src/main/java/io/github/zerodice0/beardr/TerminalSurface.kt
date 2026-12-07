package io.github.zerodice0.beardr

import android.content.Context
import android.opengl.GLSurfaceView
import android.os.SystemClock
import io.github.zerodice0.beardr.connection.GraphicsFrame
import javax.microedition.khronos.egl.EGLConfig
import javax.microedition.khronos.opengles.GL10

internal object NativeBridge {
    init { System.loadLibrary("beardr_android") }
    external fun install(regular: ByteArray, bold: ByteArray, symbols: ByteArray)
    external fun create()
    external fun resize(width: Int, height: Int, font: Float): IntArray
    external fun reset()
    external fun feed(bytes: ByteArray)
    external fun graphics(values: IntArray)
    external fun textGrid(): ByteArray?
    external fun linkGrid(x: Int, y: Int): ByteArray?
    external fun draw(scale: Float, pivotX: Float, pivotY: Float, scroll: Int): IntArray
}

internal class TerminalSurface(context: Context, private val onSize: (IntArray, Int) -> Unit,
    private val onCursor: (IntArray) -> Unit, private val onDiagnostic: (String) -> Unit,
    private val onGraphicsContextLost: () -> Unit) : GLSurfaceView(context) {
    @Volatile var generation = 0
    @Volatile private var graphicsEpoch = 0L
    private val graphics = TerminalGraphics()
    private var hadContext = false
    private var drawnEpoch = 0L
    private data class PendingGraphics(val epoch: Long, val frame: GraphicsFrame, val consumed: (GraphicsResult?) -> Unit)
    private val pendingGraphics = java.util.concurrent.atomic.AtomicReference<PendingGraphics?>()
    @Volatile var graphicsScroll = 0L
        set(value) { field = value; requestRender() }
    fun clearGraphics(epoch: Long) {
        graphicsEpoch = epoch
        pendingGraphics.set(null)
        requestRender()
    }
    fun receiveGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit) {
        // The connection detaches on renderer failure; do not request recovery for this frame.
        if (failed) return
        pendingGraphics.set(PendingGraphics(epoch, frame, consumed))
        requestRender()
    }
    @Volatile var fontDp = 15
        private set
    private fun resizeNative(width: Int, height: Int) {
        val font = fontDp
        val pixels = (font * resources.displayMetrics.density).coerceIn(10f, 100f)
        val size = NativeBridge.resize(width, height, pixels)
        post { onSize(size, font) }
    }

    fun setTerminalFontSize(size: Int) {
        if (fontDp == size) return
        fontDp = size.coerceIn(10, 26)
        configurationChanged()
    }
    private data class Preview(val scale: Float = 1f, val x: Float = 0f, val y: Float = 0f)
    @Volatile private var preview = Preview()
    fun previewZoom(scale: Float, x: Float = 0f, y: Float = 0f) {
        preview = Preview(scale, x, y)
        requestRender()
    }
    private var count = 0
    private var duration = 0L
    private var longest = 0L
    private var lastReport = SystemClock.elapsedRealtime()
    @Volatile private var failed = false
    private var lastCursor = IntArray(6)
    private var lastCursorGeneration: Int? = null
    private var snapshotGeneration: Int? = null
    private var rendererThread: Thread? = null
    @Volatile var observeText = false
    var onTextChanged: ((TerminalTextGrid?) -> Unit)? = null
    private var checkTextAfterDraw = false

    fun readTextGrid(result: (TerminalTextGrid?) -> Unit) {
        val epoch = generation
        queueEvent {
            val grid = if (epoch != generation || failed) null else snapshotText()
            post { result(grid.takeIf { epoch == generation }) }
        }
    }

    private fun snapshotText() = runCatching { TerminalTextGrid.parse(NativeBridge.textGrid()) }.getOrNull()

    fun readTapTarget(col: Int, row: Int, pi: Boolean, cursorHit: Boolean, result: (TerminalTapTarget) -> Unit) {
        val epoch = generation
        queueEvent {
            if (epoch != generation || failed) return@queueEvent
            val link = TerminalLinks.decode(NativeBridge.linkGrid(col, row), col)
            val target = terminalTapTarget(col, row, pi, cursorHit, graphicsScroll == 0L, link, ::snapshotText)
            post { if (epoch == generation) result(target) }
        }
    }

    init {
        fun font(id: Int) = resources.openRawResource(id).use { it.readBytes() }
        NativeBridge.install(font(R.font.d2coding_regular), font(R.font.d2coding_bold), font(R.font.herdr_symbols))
        setEGLContextClientVersion(3)
        preserveEGLContextOnPause = true
        setRenderer(object : Renderer {
            override fun onSurfaceCreated(gl: GL10?, config: EGLConfig?) = guard {
                NativeBridge.create()
                // NativeBridge keeps the terminal in thread-local storage across EGL context recreation.
                val thread = Thread.currentThread()
                if (rendererThread !== thread) {
                    rendererThread = thread
                    snapshotGeneration = null
                    lastCursorGeneration = null
                    val frameGeneration = generation
                    if (hadContext) post { if (frameGeneration == generation) onCursor(IntArray(6) { -1 }) }
                }
                if (hadContext) {
                    graphics.clear(delete = false)
                    post(onGraphicsContextLost)
                }
                hadContext = true
            }
            override fun onSurfaceChanged(gl: GL10?, width: Int, height: Int) = guard {
                resizeNative(width, height)
            }
            override fun onDrawFrame(gl: GL10?) = guard {
                val start = SystemClock.elapsedRealtimeNanos()
                val pending = pendingGraphics.getAndSet(null)
                val epoch = graphicsEpoch
                if (drawnEpoch != epoch) { graphics.clear(); drawnEpoch = epoch }
                if (pending != null && pending.epoch == epoch) {
                    pending.consumed(runCatching { graphics.apply(pending.frame) }.getOrNull())
                }
                val zoom = preview
                val frameGeneration = generation
                val scroll = graphicsScroll
                val rect = NativeBridge.draw(zoom.scale, zoom.x, zoom.y, scroll.coerceIn(0, Int.MAX_VALUE.toLong()).toInt())
                if (scroll > 0) {
                    rect[4] = -1; rect[5] = -1
                } else if (rect[4] >= 0 && rect[5] >= 0) {
                    rect[4] = (zoom.x + (rect[4] - zoom.x) * zoom.scale).toInt()
                    rect[5] = (zoom.y + (rect[5] - zoom.y) * zoom.scale).toInt()
                }
                // A frame drawn before the next pane's snapshot still belongs to the old pane.
                if (snapshotGeneration == frameGeneration && (lastCursorGeneration != frameGeneration || !lastCursor.contentEquals(rect))) {
                    lastCursor = rect; lastCursorGeneration = frameGeneration
                    post { if (frameGeneration == generation) onCursor(rect) }
                }
                if (checkTextAfterDraw) {
                    checkTextAfterDraw = false
                    if (observeText) {
                        val epoch = generation
                        val snapshot = snapshotText()
                        post { if (epoch == generation && observeText) onTextChanged?.invoke(snapshot) }
                    }
                }
                val took = SystemClock.elapsedRealtimeNanos() - start
                count++; duration += took; longest = maxOf(longest, took)
                val now = SystemClock.elapsedRealtime()
                val since = now - lastReport
                if (since >= 1000 && count >= 10) {
                    val line = "GL_FRAMES n=$count wallMs=$since meanUs=${duration / count / 1000} maxUs=${longest / 1000}"
                    post { onDiagnostic(line) }
                    count = 0; duration = 0; longest = 0; lastReport = now
                } else if (since >= 3000) { count = 0; duration = 0; longest = 0; lastReport = now }
            }
        })
        renderMode = RENDERMODE_WHEN_DIRTY
    }
    fun configurationChanged() {
        val w = width; val h = height
        if (w <= 0 || h <= 0) return
        queueEvent { guard { resizeNative(w, h) } }
        requestRender()
    }
    fun receive(epoch: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
        queueEvent { guard {
            if (epoch != generation) return@guard
            if (snapshot) NativeBridge.reset()
            NativeBridge.feed(bytes)
            if (snapshot) snapshotGeneration = epoch
            checkTextAfterDraw = true
            consume()
        } }
        requestRender()
    }
    private inline fun guard(action: () -> Unit) {
        if (failed) return
        try { action() } catch (_: Exception) {
            failed = true
            pendingGraphics.set(null)
            post { onDiagnostic("NATIVE_RENDER_ERROR") }
        }
    }
}
