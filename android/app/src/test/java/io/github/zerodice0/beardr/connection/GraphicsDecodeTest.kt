package io.github.zerodice0.beardr.connection

import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.*
import org.junit.Test

/** PNG pixels are decoded while the packet is parsed, so the GL thread only uploads. */
class GraphicsDecodeTest {
    private class FakeImage : DecodedImage {
        var uploads = 0
        var recycles = 0
        override fun upload() { uploads++ }
        override fun recycle() { recycles++ }
    }

    private class FakeDecoder(private val produce: (GraphicsAsset) -> FakeImage? = { FakeImage() }) : PngDecoder {
        val requested = mutableListOf<GraphicsAsset>()
        val images = mutableListOf<FakeImage>()
        val threads = mutableSetOf<Thread>()
        override fun decode(bytes: ByteArray, asset: GraphicsAsset): DecodedImage? {
            requested += asset
            threads += Thread.currentThread()
            return produce(asset)?.also { images += it }
        }
    }

    private fun pngHeader(width: Int, height: Int): ByteArray =
        ByteBuffer.allocate(33).putLong(0x89504e470d0a1a0auL.toLong()).putInt(13).putInt(0x49484452)
            .putInt(width).putInt(height).array()

    private fun packet(assets: List<String>, payload: ByteArray, placed: List<String>): ByteArray {
        val placements = placed.joinToString(",") { id ->
            """{"id":"$id","col":0,"row":0,"cols":1,"rows":1,"sourceX":0,"sourceY":0,
                "sourceWidth":4,"sourceHeight":3,"offsetX":0,"offsetY":0,"z":0}"""
        }
        val json = """{"cols":2,"rows":3,"cellWidth":12,"cellHeight":20,"visible":true,"more":false,
            "placements":[$placements],"assets":[${assets.joinToString(",")}],"retained":[],"omitted":[]}""".toByteArray()
        return ByteBuffer.allocate(4 + json.size + payload.size).order(ByteOrder.LITTLE_ENDIAN)
            .putInt(json.size).put(json).put(payload).array()
    }

    private fun png(id: String) = """{"id":"$id","format":2,"width":4,"height":3,"byteLength":33}"""

    @Test fun decodesPlacedPngOnTheParsingThreadAndHandsOverEachImageOnce() {
        val decoder = FakeDecoder()
        val frame = GraphicsFrame.parse(packet(listOf(png("a")), pngHeader(4, 3), listOf("a")), png = decoder)
        assertEquals(listOf("a"), decoder.requested.map { it.id })
        assertEquals(setOf(Thread.currentThread()), decoder.threads)
        val asset = frame.assets.single()
        val image = frame.takeDecoded(asset)
        assertSame(decoder.images.single(), image)
        assertNull(frame.takeDecoded(asset))
        // Nothing left to free after the upload took ownership.
        frame.release()
        assertEquals(0, decoder.images.single().recycles)
    }

    @Test fun skipsAssetsThatCannotBeUploadedOrAreNotPlaced() {
        val decoder = FakeDecoder()
        val wrongHeader = packet(listOf(png("a")), pngHeader(5, 3), listOf("a"))
        assertNull(GraphicsFrame.parse(wrongHeader, png = decoder).takeDecoded(GraphicsAsset("a", 4, 3, 2, 0, 33)))
        val unplaced = GraphicsFrame.parse(packet(listOf(png("a")), pngHeader(4, 3), emptyList()), png = decoder)
        assertNull(unplaced.takeDecoded(unplaced.assets.single()))
        val rgb = """{"id":"a","format":0,"width":1,"height":1,"byteLength":3}"""
        GraphicsFrame.parse(packet(listOf(rgb), byteArrayOf(1, 2, 3), listOf("a")), png = decoder)
        assertTrue(decoder.requested.isEmpty())
        // Without a decoder (tests, or a frame that is only inspected) nothing is decoded.
        val plain = GraphicsFrame.parse(packet(listOf(png("a")), pngHeader(4, 3), listOf("a")))
        assertNull(plain.takeDecoded(plain.assets.single()))
    }

    @Test fun anImageTheDecoderRejectsStaysAbsent() {
        val frame = GraphicsFrame.parse(packet(listOf(png("a")), pngHeader(4, 3), listOf("a")),
            png = FakeDecoder { null })
        assertNull(frame.takeDecoded(frame.assets.single()))
    }

    @Test fun releaseRecyclesImagesNobodyTookExactlyOnce() {
        val decoder = FakeDecoder()
        val payload = pngHeader(4, 3) + pngHeader(4, 3)
        val frame = GraphicsFrame.parse(packet(listOf(png("a"), png("b")), payload, listOf("a", "b")), png = decoder)
        val taken = frame.takeDecoded(frame.assets.first())!!
        frame.release()
        frame.release()
        assertEquals(0, (taken as FakeImage).recycles)
        assertEquals(listOf(0, 1), decoder.images.map { it.recycles })
        assertNull(frame.takeDecoded(frame.assets.last()))
    }

    @Test fun aDecoderFailureFreesEarlierImagesAndPropagates() {
        var calls = 0
        val decoder = FakeDecoder { if (++calls == 2) throw IllegalStateException("boom") else FakeImage() }
        val payload = pngHeader(4, 3) + pngHeader(4, 3)
        assertThrows(IllegalStateException::class.java) {
            GraphicsFrame.parse(packet(listOf(png("a"), png("b")), payload, listOf("a", "b")), png = decoder)
        }
        assertEquals(1, decoder.images.size)
        assertEquals(1, decoder.images.single().recycles)
    }

    @Test fun invalidPacketsAreRejectedBeforeAnyDecode() {
        val decoder = FakeDecoder()
        assertThrows(IllegalArgumentException::class.java) {
            GraphicsFrame.parse(packet(listOf(png("a")), pngHeader(4, 3) + 0, listOf("a")), png = decoder)
        }
        assertTrue(decoder.requested.isEmpty())
    }
}
