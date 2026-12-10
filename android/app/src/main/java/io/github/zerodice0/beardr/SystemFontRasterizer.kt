package io.github.zerodice0.beardr

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import java.io.File
import kotlin.math.ceil

/** Platform Skia handles COLRv1 paints that the Rust outline rasterizer cannot. */
object SystemFontRasterizer {
    private val faces = HashMap<Pair<String, Int>, Typeface>()
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG)

    /** Header [width, height, left, top], then straight ARGB pixels. Native raster worker only. */
    @JvmStatic fun rasterize(path: String, index: Int, text: String, size: Float): IntArray {
        val face = faces.getOrPut(path to index) { Typeface.Builder(File(path)).setTtcIndex(index).build() }
        paint.typeface = face
        paint.textSize = size
        paint.color = android.graphics.Color.WHITE
        val metrics = paint.fontMetrics
        val baseline = ceil(-metrics.ascent)
        val width = ceil(paint.measureText(text)).toInt().coerceAtLeast(1)
        val height = ceil(baseline + metrics.descent).toInt().coerceAtLeast(1)
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        try {
            Canvas(bitmap).drawText(text, 0f, baseline, paint)
            val result = IntArray(width * height + 4)
            result[0] = width; result[1] = height; result[2] = 0; result[3] = baseline.toInt()
            bitmap.getPixels(result, 4, width, 0, 0, width, height)
            return result
        } finally { bitmap.recycle() }
    }
}
