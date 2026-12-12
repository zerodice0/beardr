package io.github.zerodice0.beardr.connection

import okio.ByteString
import org.json.JSONArray
import org.json.JSONObject
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.zip.Inflater

internal const val GRAPHICS_CACHE_BYTES = 64 * 1024 * 1024
internal const val GRAPHICS_CACHE_ASSETS = 256
private const val FRAME_BYTES = 30 * 1024 * 1024
private const val METADATA_BYTES = 3 * 1024 * 1024
private const val LIMIT = 4096
private const val DEFER_INFLATE_BYTES = 8 * 1024 * 1024
private const val MAX_REPARSE_BYTES = 64 * 1024

internal data class GraphicsGeometry(val cols: Int, val rows: Int, val cellWidth: Int, val cellHeight: Int) {
    fun json(): JSONObject = JSONObject().put("cols", cols).put("rows", rows)
        .put("cellWidth", cellWidth).put("cellHeight", cellHeight)
}

internal data class GraphicsAsset(val id: String, val width: Int, val height: Int, val format: Int,
    val offset: Int, val length: Int) {
    val cost get() = width * height * 4
    fun hasPngHeader(bytes: ByteArray): Boolean {
        if (length < 33) return false
        val header = ByteBuffer.wrap(bytes, offset, 24)
        return header.int == 0x89504e47.toInt() && header.int == 0x0d0a1a0a && header.int == 13 &&
            header.int == 0x49484452 && header.int == width && header.int == height
    }
}

/** A decoded image waiting for the GL thread. It is created off that thread; only [upload] needs it. */
internal interface DecodedImage {
    /** Copies the pixels into the bound GL_TEXTURE_2D. GL thread only. */
    fun upload()
    fun recycle()
}

/** What the GL thread holds: asset id to RGBA cost, plus ids it refused. A snapshot, never mutated. */
internal class GraphicsCacheView(val costs: Map<String, Int>, val rejected: Set<String>) {
    companion object { val EMPTY = GraphicsCacheView(emptyMap(), emptySet()) }
}

/** Upper bound for bitmaps a frame may hold before the GL thread asks for them. */
internal const val PREDECODE_BYTES = 8 * 1024 * 1024

internal interface PngDecoder {
    /** False while nothing will draw (backgrounded): the GL thread then decodes lazily on upload. */
    fun enabled(): Boolean = true

    /** The GL thread's cache as last applied, used to skip images it will not upload. */
    fun cache(): GraphicsCacheView = GraphicsCacheView.EMPTY

    /**
     * Decodes a PNG asset, or returns null when the image can never be shown. Running out of
     * memory is not a verdict on the image: it propagates so the caller can leave the asset for
     * the GL thread's one-at-a-time decode.
     */
    fun decode(bytes: ByteArray, asset: GraphicsAsset): DecodedImage?
}

internal data class GraphicsPlacement(val id: String, val col: Int, val row: Int, val cols: Int, val rows: Int,
    val sourceX: Int, val sourceY: Int, val sourceWidth: Int, val sourceHeight: Int, val offsetX: Int,
    val offsetY: Int, val z: Int)

internal data class GraphicsFrame(val scene: GraphicsGeometry, val visible: Boolean, val more: Boolean,
    val assets: List<GraphicsAsset>, val placements: List<GraphicsPlacement>, val retained: Set<String>,
    val omitted: Set<String>, private val bytes: ByteArray, private val inflated: Map<String, ByteArray>,
    private val decoded: MutableMap<String, DecodedImage> = hashMapOf(),
    private val rejectedPng: Set<String> = emptySet()) {
    /** True when the parse-time decode found the image unusable, so the GL thread must not retry. */
    fun pngRejected(asset: GraphicsAsset): Boolean = asset.id in rejectedPng

    fun assetBytes(asset: GraphicsAsset): ByteArray = inflated[asset.id] ?: bytes

    /** Hands over the image decoded while parsing; the caller must recycle it. */
    @Synchronized fun takeDecoded(asset: GraphicsAsset): DecodedImage? = decoded.remove(asset.id)

    /** Frees images no one took (frame dropped, superseded or only partly applied). Safe to repeat. */
    @Synchronized fun release() {
        decoded.values.forEach { it.recycle() }
        decoded.clear()
    }

    companion object {
        const val MAX_BYTES = 4 + METADATA_BYTES + FRAME_BYTES

        fun parse(bytes: ByteArray, zlib: Boolean = false, png: PngDecoder? = null): GraphicsFrame =
            checkNotNull(parse(bytes, zlib, png, onReader = false))

        /** A null result leaves a small wire packet for the consumer to inflate off the socket reader. */
        fun parse(bytes: ByteArray, zlib: Boolean, png: PngDecoder?, onReader: Boolean): GraphicsFrame? {
            require(bytes.size in 4..MAX_BYTES)
            val metadata = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).int
            require(metadata in 0..minOf(METADATA_BYTES, bytes.size - 4))
            var offset = metadata + 4
            require(bytes.size - offset <= FRAME_BYTES)
            val scene = JSONObject(String(bytes, 4, metadata, Charsets.UTF_8))
            val grid = GraphicsGeometry(scene.int("cols", 0, 1000), scene.int("rows", 0, 600),
                scene.int("cellWidth", 0, 256), scene.int("cellHeight", 0, 256))
            val ids = hashSetOf<String>()
            val compressed = mutableMapOf<String, Pair<Int, Int>>()
            var decoded = 0
            val assets = scene.array("assets", 64) { i -> getJSONObject(i).run {
                val assetId = id(get("id"))
                val width = int("width", 1, LIMIT)
                val height = int("height", 1, LIMIT)
                val format = int("format", 0, 2)
                val wireLength = int("byteLength", 1, bytes.size - offset)
                val expected = width * height * (3 + format)
                require(ids.add(assetId))
                val asset = if (has("encoding") || has("decodedByteLength")) {
                    require(zlib && get("encoding") == "zlib" && format < 2)
                    val length = int("decodedByteLength", 1, FRAME_BYTES)
                    require(length == expected)
                    compressed[assetId] = offset to wireLength
                    GraphicsAsset(assetId, width, height, format, 0, length)
                } else {
                    require(format == 2 || wireLength == expected)
                    GraphicsAsset(assetId, width, height, format, offset, wireLength)
                }
                offset += wireLength
                decoded += asset.cost
                require(decoded <= FRAME_BYTES)
                asset
            } }
            require(offset == bytes.size)
            // Re-parsing a compact packet is cheap compared to expanding several MiB on the reader.
            // Don't make a second large wire copy or predecode any PNG before deciding to defer.
            if (onReader && bytes.size <= MAX_REPARSE_BYTES && compressed.isNotEmpty() &&
                assets.sumOf { if (it.id in compressed) it.length else 0 } >= DEFER_INFLATE_BYTES) return null
            val placements = scene.array("placements", LIMIT) { i -> getJSONObject(i).run {
                val col = int("col", 0, grid.cols - 1)
                val row = int("row", 0, grid.rows - 1)
                val x = int("sourceX", 0, LIMIT - 1)
                val y = int("sourceY", 0, LIMIT - 1)
                GraphicsPlacement(id(get("id")), col, row, int("cols", 1, grid.cols - col),
                    int("rows", 1, grid.rows - row), x, y, int("sourceWidth", 1, LIMIT - x),
                    int("sourceHeight", 1, LIMIT - y), int("offsetX", 0, grid.cellWidth - 1),
                    int("offsetY", 0, grid.cellHeight - 1), int("z", Int.MIN_VALUE, Int.MAX_VALUE))
            } }
            val visible = scene.get("visible") as Boolean
            val more = scene.get("more") as Boolean
            val retained = scene.array("retained", LIMIT) { id(get(it)) }.toSet()
            val omitted = scene.array("omitted", LIMIT) { id(get(it)) }.toSet()
            val inflated = buildMap {
                for (asset in assets) {
                    val (start, length) = compressed[asset.id] ?: continue
                    put(asset.id, inflate(bytes, start, length, asset.length))
                }
            }
            // Decode here, off the GL thread, only what the GL thread is about to upload and
            // only up to PREDECODE_BYTES. Anything else is decoded at upload, one bitmap at a time.
            val images = hashMapOf<String, DecodedImage>()
            val rejected = hashSetOf<String>()
            try {
                if (png != null && png.enabled()) predecode(png, bytes, assets, placements, images, rejected)
            } catch (failure: Throwable) {
                images.values.forEach { it.recycle() }
                throw failure
            }
            return GraphicsFrame(grid, visible, more, assets, placements, retained, omitted, bytes, inflated, images,
                rejected)
        }

        /** Mirrors the GL thread's admission order so unused or over-budget PNGs are never decoded. */
        private fun predecode(png: PngDecoder, bytes: ByteArray, assets: List<GraphicsAsset>,
            placements: List<GraphicsPlacement>, images: MutableMap<String, DecodedImage>, rejected: MutableSet<String>) {
            val view = png.cache()
            val shown = placements.mapTo(hashSetOf()) { it.id }
            // Visible textures stay; everything else can be evicted to make room.
            var held = 0L
            var count = 0
            for ((id, cost) in view.costs) if (id in shown) { held += cost; count++ }
            var spent = 0L
            for (asset in assets) {
                if (asset.id !in shown || asset.id in view.costs || asset.id in view.rejected) continue
                if (held + asset.cost > GRAPHICS_CACHE_BYTES || count >= GRAPHICS_CACHE_ASSETS) continue
                held += asset.cost
                count++
                if (asset.format != 2 || asset.id in images || !asset.hasPngHeader(bytes)) continue
                if (spent > 0 && spent + asset.cost > PREDECODE_BYTES) continue
                val image = try { png.decode(bytes, asset) } catch (_: OutOfMemoryError) { return }
                if (image == null) rejected.add(asset.id) else { images[asset.id] = image; spent += asset.cost }
            }
        }

        private fun inflate(bytes: ByteArray, offset: Int, size: Int, length: Int): ByteArray {
            val output = ByteArray(length)
            val inflater = Inflater()
            try {
                inflater.setInput(bytes, offset, size)
                var written = 0
                while (written < length && !inflater.finished()) {
                    val count = inflater.inflate(output, written, length - written)
                    require(count > 0)
                    written += count
                }
                // Permit only the stream trailer after the declared pixels, never more output.
                require(written == length && (inflater.finished() || inflater.inflate(ByteArray(1)) == 0) &&
                    inflater.finished() && inflater.remaining == 0)
                return output
            } finally { inflater.end() }
        }

        private fun id(value: Any): String = (value as String).also { require(it.length in 1..128) }
        private fun JSONObject.int(key: String, min: Int, max: Int): Int {
            val number = (get(key) as Number).toDouble()
            require(number >= min && number <= max && number == number.toInt().toDouble())
            return number.toInt()
        }
        private fun <T> JSONObject.array(key: String, max: Int, read: JSONArray.(Int) -> T): List<T> =
            getJSONArray(key).let { array ->
                require(array.length() <= max)
                List(array.length()) { array.read(it) }
            }
    }
}

/** Counts the active packet as well as queued wire buffers until application finishes. */
internal class GraphicsInbox(window: Boolean) {
    enum class Offer { START, QUEUED, CLOSED, OVERFLOW }

    private val limit = if (window) 4 else 1
    private val packets = ArrayDeque<ByteString>()
    private var activeSize: Int? = null
    private var wireBytes = 0
    private var draining = false
    private var closed = false

    @Synchronized fun offer(bytes: ByteString): Offer {
        if (closed) return Offer.CLOSED
        if (packets.size + (if (activeSize == null) 0 else 1) >= limit ||
            bytes.size !in 4..(GraphicsFrame.MAX_BYTES - wireBytes)) return Offer.OVERFLOW
        packets.addLast(bytes)
        wireBytes += bytes.size
        if (draining) return Offer.QUEUED
        draining = true
        return Offer.START
    }

    @Synchronized fun next(): ByteString? {
        check(activeSize == null)
        val bytes = packets.removeFirstOrNull()
        if (bytes == null) draining = false
        activeSize = bytes?.size
        return bytes
    }

    @Synchronized fun consumed(): Boolean {
        wireBytes -= checkNotNull(activeSize)
        activeSize = null
        return !closed
    }

    @Synchronized fun close() {
        closed = true
        packets.clear()
        wireBytes = activeSize ?: 0
    }
}
