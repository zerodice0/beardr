package io.github.zerodice0.beardr.connection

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
        assertArrayEquals(byteArrayOf(1, 2, 3), frame.assets.single().let { frame.bytes.copyOfRange(it.offset, it.offset + it.length) })
    }

    @Test fun rejectsMalformedSizesAndOffGridPlacements() {
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata, byteArrayOf(1))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata, byteArrayOf(1, 2, 3, 4))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata.replace("\"row\":2", "\"row\":3"))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata.replace("\"row\":2", "\"row\":2.5"))) }
        assertThrows(IllegalArgumentException::class.java) { GraphicsFrame.parse(packet(metadata.replace("\"width\":1", "\"width\":2"))) }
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
