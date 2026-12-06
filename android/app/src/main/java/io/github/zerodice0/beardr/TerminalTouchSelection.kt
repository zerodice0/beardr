package io.github.zerodice0.beardr

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.PersistableBundle
import android.view.View
import android.widget.Button
import android.widget.FrameLayout
import kotlin.math.floor
import kotlin.math.roundToInt

internal class TerminalTouchSelection(private val parent: FrameLayout, private val surface: TerminalSurface) {
    private val context = parent.context
    private val density = context.resources.displayMetrics.density
    private fun dp(value: Int) = (value * density).roundToInt()
    private var grid: TerminalTextGrid? = null
    private var anchor: IntRange? = null
    private var range: IntRange? = null
    private var token = 0
    private var pending = false
    private var releasing = false
    private var end: Pair<Float, Float>? = null
    private var copiedText = ""
    var cellWidth = 1
    var cellHeight = 1
    val active: Boolean get() = pending || anchor != null
    val visible: Boolean get() = range != null

    val highlight = object : View(context) {
        private val paint = Paint().apply { color = 0x4a91ddcb }
        override fun onDraw(canvas: Canvas) {
            for (mark in marks()) canvas.drawRect(mark, paint)
        }
    }.apply { importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO }

    val button = Button(context).apply {
        text = "복사"
        isAllCaps = false
        textSize = 12f
        setTextColor(0xff91ddcb.toInt())
        background = GradientDrawable().apply {
            cornerRadius = dp(8).toFloat()
            setColor(0xff18262d.toInt())
            setStroke(dp(1), 0xff34504f.toInt())
        }
        setPadding(0, 0, 0, 0)
        visibility = View.GONE
        setOnClickListener {
            val text = copiedText
            clear()
            if (text.isNotEmpty()) {
                val clip = ClipData.newPlainText("터미널 텍스트", text)
                if (Build.VERSION.SDK_INT >= 33) clip.description.extras = PersistableBundle().apply {
                    putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true)
                }
                context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(clip)
            }
        }
    }

    init {
        surface.onTextChanged = { updated ->
            val selected = range
            if (anchor == null && selected != null && grid?.matches(updated, selected) != true) clear()
        }
    }

    fun start(x: Float, y: Float) {
        val ticket = ++token
        pending = true
        surface.readTextGrid { snapshot ->
            if (ticket != token) return@readTextGrid
            pending = false
            val word = snapshot?.word(column(x), row(y))
            if (word == null) { clear(); return@readTextGrid }
            grid = snapshot
            anchor = word
            range = word
            val moved = end
            if (moved != null) extend(moved.first, moved.second) else highlight.invalidate()
            if (releasing) finish()
        }
    }

    fun extend(x: Float, y: Float) {
        if (pending) { end = x to y; return }
        val origin = anchor ?: return
        val cell = grid?.cell(column(x), row(y)) ?: return
        range = minOf(origin.first, cell.first)..maxOf(origin.last, cell.last)
        highlight.invalidate()
    }

    fun finish() {
        if (pending) { releasing = true; return }
        val selected = range ?: return
        copiedText = grid?.selectedText(selected).orEmpty()
        if (copiedText.isEmpty()) { clear(); return }
        anchor = null
        surface.observeText = true
        placeButton()
    }

    fun clear() {
        token++
        grid = null
        pending = false
        releasing = false
        anchor = null
        range = null
        end = null
        copiedText = ""
        surface.observeText = false
        highlight.invalidate()
        button.visibility = View.GONE
    }

    private fun column(x: Float) = floor(x / cellWidth).toInt()
    private fun row(y: Float) = floor(y / cellHeight).toInt()

    private fun marks(): List<Rect> {
        val cols = grid?.cols ?: return emptyList()
        val selected = range ?: return emptyList()
        val first = selected.first / cols
        val last = selected.last / cols
        fun rect(left: Int, top: Int, right: Int, bottom: Int) = Rect(left * cellWidth, top * cellHeight, right * cellWidth, bottom * cellHeight)
        val x = selected.first % cols
        val endX = selected.last % cols + 1
        if (first == last) return listOf(rect(x, first, endX, first + 1))
        return buildList {
            add(rect(x, first, cols, first + 1))
            if (last > first + 1) add(rect(0, first + 1, cols, last))
            add(rect(0, last, endX, last + 1))
        }
    }

    private fun placeButton() {
        val marks = marks()
        val first = marks.firstOrNull() ?: return
        val last = marks.last()
        val gap = dp(6)
        val w = dp(64).coerceAtMost(parent.width)
        val h = dp(48).coerceAtMost(parent.height)
        val maxX = (parent.width - gap - w).coerceAtLeast(0)
        val maxY = (parent.height - gap - h).coerceAtLeast(0)
        val x = (last.right - w).coerceIn(minOf(gap, maxX), maxX)
        val at = listOf(x to last.bottom + gap, x to first.top - gap - h,
            first.left - gap - w to first.top.coerceIn(0, maxY), last.right + gap to (last.bottom - h).coerceIn(0, maxY))
            .firstOrNull { (left, top) -> left in 0..maxX && top in 0..maxY && marks.none { Rect.intersects(it, Rect(left, top, left + w, top + h)) } }
            ?: (x to (last.bottom + gap).coerceIn(0, maxY))
        button.layoutParams = FrameLayout.LayoutParams(w, h).apply { leftMargin = at.first; topMargin = at.second }
        button.visibility = View.VISIBLE
    }
}
