package io.github.zerodice0.beardr.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

/** The SVG strokes used by the web key bar, in its 20 × 20 viewport. */
internal object KeyBarIcons {
    val Attach = vector("Attach image") {
        strokePath("m7 11 5-5a2 2 0 0 1 3 3l-6 6a3.5 3.5 0 0 1-5-5l6-6a4.5 4.5 0 0 1 6.4 6.4l-6 6", 1.4f)
    }
    val Keyboard = vector("Open keyboard") {
        // The SVG rect has x=2.5, y=5.5, size 15 × 9, and a 1.5 corner radius.
        strokePath("M4 5.5h12a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5H4a1.5 1.5 0 0 1-1.5-1.5V7A1.5 1.5 0 0 1 4 5.5Z", 1.4f)
        strokePath("M5.5 8.5h1M9.5 8.5h1M13.5 8.5h1M6.5 11.5h7", 1.4f)
    }
    val Chevron = vector("Toggle key bar", size = 18) { strokePath("M5 8l5 5 5-5", 1.6f) }
    val Mouse = vector("Mouse mode", size = 18, viewport = 24f) {
        // Same outline as the web SVG: rect (5, 2), 14 × 20, radius 7, and a center stroke.
        strokePath("M12 2a7 7 0 0 1 7 7v6a7 7 0 0 1-14 0V9a7 7 0 0 1 7-7Z M12 5v5", 2f)
    }

    private fun vector(name: String, size: Int = 20, viewport: Float = 20f, draw: ImageVector.Builder.() -> Unit) =
        ImageVector.Builder(name, size.dp, size.dp, viewport, viewport).apply(draw).build()

    private fun ImageVector.Builder.strokePath(data: String, width: Float) {
        addPath(addPathNodes(data), stroke = SolidColor(Color.Black), strokeLineWidth = width,
            strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round)
    }
}
