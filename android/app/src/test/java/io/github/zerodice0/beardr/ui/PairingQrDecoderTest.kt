package io.github.zerodice0.beardr.ui

import com.google.zxing.BarcodeFormat
import com.google.zxing.DecodeHintType
import com.google.zxing.EncodeHintType
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.qrcode.QRCodeWriter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PairingQrDecoderTest {
    private val decoder = pairingQrDecoderFactory().createDecoder(emptyMap<DecodeHintType, Any>())

    @Test
    fun decodesBothPolaritiesOnSuccessiveFrames() {
        val normal = qrImage(dark = 0xff000000.toInt(), light = 0xffffffff.toInt())
        val inverted = normal.invert()

        assertNull(decoder.decode(normal)) // First frame is tried inverted.
        assertEquals(PAIRING_URL, decoder.decode(normal)?.text)
        assertEquals(PAIRING_URL, decoder.decode(inverted)?.text)
        assertNull(decoder.decode(inverted)) // The next frame is tried normally.
    }

    @Test
    fun decodesLightTerminalBlocksWithNarrowQuietZone() {
        // Dense1x2 draws two rows per character cell; each half can be slightly taller than wide.
        val terminal = qrImage(
            dark = 0xffdddddd.toInt(), light = 0xff181818.toInt(),
            margin = 2, moduleWidth = 6, moduleHeight = 7,
        )

        assertEquals(PAIRING_URL, decoder.decode(terminal)?.text)
    }

    private fun qrImage(
        dark: Int,
        light: Int,
        margin: Int = 4,
        moduleWidth: Int = 8,
        moduleHeight: Int = 8,
    ): RGBLuminanceSource {
        val modules = QRCodeWriter().encode(
            PAIRING_URL, BarcodeFormat.QR_CODE, 0, 0, mapOf(EncodeHintType.MARGIN to margin),
        )
        val width = modules.width * moduleWidth
        val height = modules.height * moduleHeight
        val pixels = IntArray(width * height) { index ->
            if (modules[(index % width) / moduleWidth, (index / width) / moduleHeight]) dark else light
        }
        return RGBLuminanceSource(width, height, pixels)
    }

    private companion object {
        const val PAIRING_URL = "https://example.test:8445/#pair=0123456789abcdefghijklmnopqrstuv"
    }
}
