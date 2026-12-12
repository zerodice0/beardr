package io.github.zerodice0.beardr.connection

import java.io.ByteArrayOutputStream
import java.util.zip.DeflaterOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.*
import org.junit.Test

class GraphicsFrameTest {
    private val metadata = """{"cols":2,"rows":3,"cellWidth":12,"cellHeight":20,"visible":true,"more":false,
        "placements":[{"id":"a","col":0,"row":2,"cols":1,"rows":1,"sourceX":0,"sourceY":0,
        "sourceWidth":1,"sourceHeight":1,"offsetX":0,"offsetY":2,"z":-1}],
        "assets":[{"id":"a","format":0,"width":1,"height":1,"byteLength":3}],"retained":[],"omitted":[]}"""

    private fun packet(json: String, bytes: ByteArray = byteArrayOf(1, 2, 3)): ByteArray {
        val text = json.toByteArray()
        return ByteBuffer.allocate(4 + text.size + bytes.size).order(ByteOrder.LITTLE_ENDIAN)
            .putInt(text.size).put(text).put(bytes).array()
    }

    @Test fun sceneRetainsPlacementAndExactAssetRange() {
        val frame = GraphicsFrame.parse(packet(metadata))
        assertEquals(GraphicsGeometry(2, 3, 12, 20), frame.scene)
        assertEquals(2, frame.placements.single().row)
        assertEquals(-1, frame.placements.single().z)
        assertArrayEquals(byteArrayOf(1, 2, 3), frame.assets.single().let { frame.assetBytes(it).copyOfRange(it.offset, it.offset + it.length) })
    }

    @Test fun rejectsMalformedSizesAndOffGridPlacements() {
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata, byteArrayOf(1))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata, byteArrayOf(1, 2, 3, 4))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata.replace("\"row\":2", "\"row\":3"))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata.replace("\"row\":2", "\"row\":2.5"))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata.replace("\"width\":1", "\"width\":2"))) }
    }

    private fun zlib(bytes: ByteArray): ByteArray = ByteArrayOutputStream().also { output ->
        DeflaterOutputStream(output).use { it.write(bytes) }
    }.toByteArray()

    private fun compressedAsset(length: Int, wire: Int, format: Int, width: Int, height: Int) =
        """{"id":"a","format":$format,"width":$width,"height":$height,"byteLength":$wire,"encoding":"zlib","decodedByteLength":$length}"""

    private fun withAssets(vararg assets: String) = metadata.replace(
        """{"id":"a","format":0,"width":1,"height":1,"byteLength":3}""", assets.joinToString(","))

    @Test fun decodesNegotiatedRgbAndRgbaBeforeRenderingAndKeepsMixedAssetRanges() {
        for (format in 0..1) {
            val pixels = ByteArray(32 * 32 * (3 + format)) { (it % 256).toByte() }
            val compressed = zlib(pixels)
            val raw = byteArrayOf(3, 2, 1)
            val scene = withAssets(compressedAsset(pixels.size, compressed.size, format, 32, 32),
                """{"id":"b","format":0,"width":1,"height":1,"byteLength":3}""")
            val data = packet(scene, compressed + raw)
            assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(data) }
            val frame = GraphicsFrame.parse(data, zlib = true)
            val (first, second) = frame.assets
            assertEquals(format, first.format)
            assertEquals(pixels.size, first.length)
            assertArrayEquals(pixels, frame.assetBytes(first))
            assertArrayEquals(raw, frame.assetBytes(second).copyOfRange(second.offset, second.offset + second.length))
        }
    }

    @Test fun onlyCompactLargeInflatesAreDeferredAndTheWorkerStillChecksTheStream() {
        val pixels = ByteArray(2048 * 1024 * 4)
        val compressed = zlib(pixels)
        val scene = withAssets(compressedAsset(pixels.size, compressed.size, 1, 2048, 1024))
        val bytes = packet(scene, compressed)
        fun onReader(data: ByteArray) = GraphicsFrame.parse(data, zlib = true, png = null, onReader = true)
        assertNull(onReader(bytes))
        val frame = GraphicsFrame.parse(bytes, zlib = true)
        assertArrayEquals(pixels, frame.assetBytes(frame.assets.single()))
        assertThrows(IllegalArgumentException::class.java) {
            GraphicsFrame.parse(bytes, zlib = false, png = null, onReader = true)
        }
        assertThrows(IllegalArgumentException::class.java) { onReader(bytes.copyOf(bytes.size - 1)) }
        val corrupt = bytes.clone().also { it[it.lastIndex] = (it.last().toInt() xor 1).toByte() }
        assertNull(onReader(corrupt))
        assertThrows(java.util.zip.DataFormatException::class.java) { GraphicsFrame.parse(corrupt, zlib = true) }

        val small = zlib(ByteArray(4))
        assertNotNull(onReader(packet(withAssets(compressedAsset(4, small.size, 1, 1, 1)), small)))
        assertNotNull(onReader(packet(metadata)))
        // Metadata padding alone can make a second wire copy too expensive.
        assertNotNull(onReader(packet(scene + " ".repeat(64 * 1024), compressed)))
    }

    @Test fun rejectsMismatchedOversizedAndOverexpandingCompressedAssets() {
        val compressed = zlib(ByteArray(1024 * 1024))
        fun parse(length: Int, format: Int = 1, width: Int = 1, height: Int = 1, payload: ByteArray = compressed) =
            GraphicsFrame.parse(packet(withAssets(compressedAsset(length, payload.size, format, width, height)), payload), zlib = true)
        assertThrows(IllegalArgumentException::class.java) { parse(4) }
        assertThrows(IllegalArgumentException::class.java) { parse(3) }
        assertThrows(IllegalArgumentException::class.java) { parse(4, format = 2) }
        assertThrows(IllegalArgumentException::class.java) { parse(4096 * 4096 * 4, width = 4096, height = 4096) }
        assertThrows(IllegalArgumentException::class.java) { parse(4, payload = zlib(ByteArray(3))) }
        val valid = zlib(ByteArray(4))
        assertThrows(IllegalArgumentException::class.java) { parse(4, payload = valid + 0.toByte()) }
        assertThrows(IllegalArgumentException::class.java) { parse(4, payload = valid.copyOf(valid.size - 1)) }
        val asset = compressedAsset(2048 * 2048 * 4, 1, 1, 2048, 2048)
        assertThrows(IllegalArgumentException::class.java) {
            GraphicsFrame.parse(packet(withAssets(asset, asset.replace("\"a\"", "\"b\"")), ByteArray(2)), zlib = true)
        }
    }

    @Test fun boundsDecodedPngBeforeAllocation() {
        val oversized = metadata.replace("\"format\":0,\"width\":1,\"height\":1", "\"format\":2,\"width\":4096,\"height\":4096")
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(oversized)) }
        val png = ByteBuffer.allocate(33).putLong(0x89504e470d0a1a0auL.toLong()).putInt(13).putInt(0x49484452)
            .putInt(4).putInt(3).array()
        assertTrue(GraphicsAsset("a", 4, 3, 2, 0, 33).hasPngHeader(png))
        assertFalse(GraphicsAsset("a", 4, 2, 2, 0, 33).hasPngHeader(png))
    }
}
