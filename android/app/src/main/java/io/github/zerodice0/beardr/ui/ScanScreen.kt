package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.google.zxing.BarcodeFormat
import com.google.zxing.ResultPoint
import com.google.zxing.client.android.Intents
import com.journeyapps.barcodescanner.BarcodeCallback
import com.journeyapps.barcodescanner.BarcodeResult
import com.journeyapps.barcodescanner.BarcodeView
import com.journeyapps.barcodescanner.CameraPreview
import com.journeyapps.barcodescanner.DefaultDecoderFactory

// A light terminal foreground can render the QR's dark modules as light pixels.
internal fun pairingQrDecoderFactory() =
    DefaultDecoderFactory(listOf(BarcodeFormat.QR_CODE), null, null, Intents.Scan.MIXED_SCAN)

@Composable
internal fun ScanScreen(resumed: Boolean, result: (String) -> Unit, failed: () -> Unit, back: () -> Unit,
    notice: @Composable () -> Unit) {
    val onResult by rememberUpdatedState(result)
    val onFailure by rememberUpdatedState(failed)
    var camera by remember { mutableStateOf<BarcodeView?>(null) }
    DisposableEffect(camera, resumed) {
        val view = camera
        if (resumed) view?.resume()
        onDispose { if (resumed) view?.pause() }
    }
    Box(Modifier.fillMaxSize()) {
        AndroidView(factory = { context ->
            BarcodeView(context).apply {
                setUseTextureView(true)
                framingRectSize = com.journeyapps.barcodescanner.Size(1_000, 1_000)
                decoderFactory = pairingQrDecoderFactory()
                addStateListener(object : CameraPreview.StateListener {
                    override fun previewSized() = Unit
                    override fun previewStarted() = Unit
                    override fun previewStopped() = Unit
                    override fun cameraClosed() = Unit
                    override fun cameraError(error: Exception) { post { onFailure() } }
                })
                decodeContinuous(object : BarcodeCallback {
                    override fun barcodeResult(result: BarcodeResult) { result.text?.let(onResult) }
                    override fun possibleResultPoints(resultPoints: List<ResultPoint>) = Unit
                })
                camera = this
            }
        }, modifier = Modifier.fillMaxSize())
        Canvas(Modifier.fillMaxSize()) {
            val side = minOf(size.width * .65f, size.height * .60f)
            val start = Offset((size.width - side) / 2, (size.height - side) / 2)
            clipRect(start.x, start.y, start.x + side, start.y + side, ClipOp.Difference) { drawRect(Ink.curtain) }
            drawRoundRect(Ink.edge, start, Size(side, side), CornerRadius(10.dp.toPx()), style = Stroke(1.dp.toPx()))
        }
        IconTap("←", "QR 스캔에서 돌아가기", action = back)
        Column(Modifier.align(Alignment.BottomCenter).padding(20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Copy("PC의 herdr에서 beardr: Phone setup에 표시된 QR을 스캔하세요.", weight = Strong)
            notice()
        }
    }
}
