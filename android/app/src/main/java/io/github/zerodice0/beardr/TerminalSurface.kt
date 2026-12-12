package io.github.zerodice0.beardr

import android.content.Context
import android.opengl.GLSurfaceView
import android.os.SystemClock
import io.github.zerodice0.beardr.connection.GraphicsFrame
import io.github.zerodice0.beardr.connection.PngDecoder
import java.util.concurrent.atomic.AtomicBoolean
import javax.microedition.khronos.egl.EGLConfig
import javax.microedition.khronos.opengles.GL10

internal object NativeBridge {
    init { System.loadLibrary("beardr_android") }
    external fun install(regular: ByteArray, bold: ByteArray, symbols: ByteArray)
    external fun create(view: GLSurfaceView)
    external fun resize(width: Int, height: Int, gridHeight: Int, font: Float, retainLowerRows: Boolean): IntArray
    external fun reset()
    external fun feed(bytes: ByteArray)
    external fun graphics(values: IntArray)
    external fun textGrid(): ByteArray?
    external fun linkGrid(x: Int, y: Int): ByteArray?
    external fun draw(scale: Float, pivotX: Float, pivotY: Float, scroll: Int, imeAnimating: Boolean): IntArray
}

internal class TerminalSurface(context: Context, private val onSize: (IntArray, Int, Boolean) -> Unit,
    private val onCursor: () -> Unit, private val onDiagnostic: (String) -> Unit,
    private val onContextLost: (terminalLost: Boolean) -> Unit) : GLSurfaceView(context) {
    @Volatile var generation = 0
    @Volatile private var graphicsEpoch = 0L
    private val graphics = TerminalGraphics()
    private var hadContext = false
    private var drawnEpoch = 0L
    private data class PendingGraphics(val epoch: Long, val frame: GraphicsFrame, val consumed: (GraphicsResult?) -> Unit)
    private val pendingGraphics = java.util.concurrent.atomic.AtomicReference<PendingGraphics?>()
    @Volatile var graphicsScroll = 0L
        set(value) { field = value; requestRender() }
    @Volatile private var foreground = true
    override fun onPause() { foreground = false; super.onPause() }
    override fun onResume() { foreground = true; super.onResume() }
    /** Lets the connection decode PNGs ahead of the GL thread while the surface is drawing. */
    val pngDecoder = object : PngDecoder by AndroidPngDecoder {
        override fun enabled() = foreground && !failed
        override fun cache() = graphics.view
    }
    fun clearGraphics(epoch: Long) {
        graphicsEpoch = epoch
        pendingGraphics.getAndSet(null)?.frame?.release()
        requestRender()
    }
    fun receiveGraphics(epoch: Long, frame: GraphicsFrame, consumed: (GraphicsResult?) -> Unit) {
        // The connection detaches on renderer failure; do not request recovery for this frame.
        if (failed) { frame.release(); return }
        pendingGraphics.getAndSet(PendingGraphics(epoch, frame, consumed))?.frame?.release()
        requestRender()
    }
    @Volatile var fontDp = 15
        private set
    @Volatile private var viewport: TerminalViewport? = null
    private var bufferWidth = 0
    private var bufferHeight = 0
    private var drawnSize: TerminalDrawSize? = null

    fun setViewport(next: TerminalViewport) {
        if (viewport == next) return
        viewport = next
        requestRender()
    }

    private fun resizeNative(view: TerminalViewport?) {
        val font = fontDp
        val pixels = (font * resources.displayMetrics.density).coerceIn(10f, 100f)
        val next = nextTerminalDrawSize(drawnSize, view, bufferWidth, bufferHeight, pixels) ?: return
        val early = view?.early == true
        val size = NativeBridge.resize(next.width, next.height, next.gridHeight, pixels, next.retainLowerRows(drawnSize, early))
        drawnSize = next
        post { onSize(size, font, early) }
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
    private val cursorFrames = TerminalCursorFrames()
    private val cursorUpdatePosted = AtomicBoolean()
    @Volatile var observeCursor = false
    fun cursorPositions(): IntArray? = cursorFrames.positions(generation)

    private fun notifyCursorChanged() {
        if (!observeCursor || !cursorUpdatePosted.compareAndSet(false, true)) return
        if (!post {
            cursorUpdatePosted.set(false)
            if (observeCursor) onCursor()
        }) cursorUpdatePosted.set(false)
    }

    @Volatile var observeText = false
    var onTextChanged: ((TerminalTextGrid?) -> Unit)? = null
    private var checkTextAfterDraw = false

    fun readTextGrid(result: (TerminalTextGrid?) -> Unit) {
        val epoch = generation
        queueEvent {
            val grid = if (epoch == generation && !failed && cursorFrames.ownsRenderer(Thread.currentThread()) &&
                cursorFrames.hasSnapshot(epoch)) snapshotText() else null
            post { result(grid.takeIf { epoch == generation }) }
        }
    }

    private fun snapshotText() = runCatching { TerminalTextGrid.parse(NativeBridge.textGrid()) }.getOrNull()

    fun readTapTarget(col: Int, row: Int, pi: Boolean, cursorHit: Boolean, result: (TerminalTapTarget) -> Unit) {
        val epoch = generation
        queueEvent {
            if (epoch != generation || failed || !cursorFrames.ownsRenderer(Thread.currentThread()) ||
                !cursorFrames.hasSnapshot(epoch)) return@queueEvent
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
                NativeBridge.create(this@TerminalSurface)
                drawnSize = null
                // Recreating EGL on the same thread does not reset the native terminal.
                val terminalLost = cursorFrames.rendererCreated(Thread.currentThread())
                if (hadContext) {
                    graphics.clear(delete = false)
                    post { onContextLost(terminalLost) }
                    if (terminalLost) notifyCursorChanged()
                }
                hadContext = true
            }
            override fun onSurfaceChanged(gl: GL10?, width: Int, height: Int) = guard {
                bufferWidth = width
                bufferHeight = height
            }
            override fun onDrawFrame(gl: GL10?) = guard {
                val start = SystemClock.elapsedRealtimeNanos()
                val view = viewport
                resizeNative(view)
                val pending = pendingGraphics.getAndSet(null)
                val epoch = graphicsEpoch
                if (drawnEpoch != epoch) { graphics.clear(); drawnEpoch = epoch }
                if (pending != null && pending.epoch == epoch) {
                    pending.consumed(runCatching { graphics.apply(pending.frame) }.getOrNull())
                } else pending?.frame?.release()
                val zoom = preview
                val frameGeneration = generation
                val scroll = graphicsScroll
                val draw = NativeBridge.draw(zoom.scale, zoom.x, zoom.y, scroll.coerceIn(0, Int.MAX_VALUE.toLong()).toInt(), view?.early == true)
                // Native worker completions wake the surface; only the raster budget retries at vsync.
                val rect = if (draw.size > 6) {
                    postOnAnimation { requestRender() }
                    draw.copyOf(6)
                } else draw
                projectTerminalCursor(rect, zoom.scale, zoom.x, zoom.y, scroll > 0)
                if (cursorFrames.publish(frameGeneration, rect)) notifyCursorChanged()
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
    fun configurationChanged() = requestRender()
    fun receive(epoch: Int, bytes: ByteArray, snapshot: Boolean, consume: () -> Unit) {
        queueEvent { guard {
            // GLSurfaceView can run queued events before creating a replacement renderer.
            // The context-loss callback will reattach rather than applying these bytes to an empty terminal.
            if (epoch != generation || !cursorFrames.ownsRenderer(Thread.currentThread()) ||
                (!snapshot && !cursorFrames.hasSnapshot(epoch))) return@guard
            if (snapshot) NativeBridge.reset()
            NativeBridge.feed(bytes)
            if (snapshot) cursorFrames.receivedSnapshot(epoch)
            checkTextAfterDraw = true
            consume()
        } }
        requestRender()
    }
    private inline fun guard(action: () -> Unit) {
        if (failed) return
        try { action() } catch (_: Exception) {
            failed = true
            pendingGraphics.getAndSet(null)?.frame?.release()
            post { onDiagnostic("NATIVE_RENDER_ERROR") }
        }
    }
}
