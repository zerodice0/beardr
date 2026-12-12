package io.github.zerodice0.beardr

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.opengl.GLES30.*
import android.opengl.GLUtils
import io.github.zerodice0.beardr.connection.GRAPHICS_CACHE_ASSETS
import io.github.zerodice0.beardr.connection.GRAPHICS_CACHE_BYTES
import io.github.zerodice0.beardr.connection.DecodedImage
import io.github.zerodice0.beardr.connection.GraphicsAsset
import io.github.zerodice0.beardr.connection.GraphicsCacheView
import io.github.zerodice0.beardr.connection.GraphicsFrame
import io.github.zerodice0.beardr.connection.PngDecoder
import java.nio.ByteBuffer

internal data class GraphicsResult(val retry: Set<String>, val missing: Boolean, val loaded: Set<String>)

private class BitmapImage(private val bitmap: Bitmap) : DecodedImage {
    // Android's bitmap stores premultiplied alpha; the renderer switches blend mode for PNG.
    override fun upload() = GLUtils.texImage2D(GL_TEXTURE_2D, 0, bitmap, 0)
    override fun recycle() = bitmap.recycle()
}

/** Used by the parsing thread, and by the GL thread for anything left undecoded. */
internal object AndroidPngDecoder : PngDecoder {
    override fun decode(bytes: ByteArray, asset: GraphicsAsset): DecodedImage? {
        val bitmap = try {
            BitmapFactory.decodeByteArray(bytes, asset.offset, asset.length,
                BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 })
        } catch (_: RuntimeException) { null } ?: return null
        if (bitmap.width != asset.width || bitmap.height != asset.height || bitmap.config != Bitmap.Config.ARGB_8888) {
            bitmap.recycle()
            return null
        }
        return BitmapImage(bitmap)
    }
}

/** Only the GL thread owns textures. The cached backing store is RGBA8, never a second bitmap copy. */
internal class TerminalGraphics {
    private data class Texture(val name: Int, val asset: GraphicsAsset) {
        fun delete() = glDeleteTextures(1, intArrayOf(name), 0)
    }
    private val textures = linkedMapOf<String, Texture>()
    private val forgotten = hashSetOf<String>()
    private val rejected = hashSetOf<String>()
    private var bytes = 0

    /** Readable from any thread; lets the parser skip images that are already uploaded or refused. */
    @Volatile var view = GraphicsCacheView.EMPTY
        private set
    private fun publish() {
        view = GraphicsCacheView(textures.mapValues { it.value.asset.cost }, rejected.toSet())
    }

    fun clear(delete: Boolean = true) {
        NativeBridge.graphics(intArrayOf())
        if (delete) textures.values.forEach { it.delete() }
        textures.clear(); forgotten.clear(); rejected.clear(); bytes = 0
        publish()
    }

    /** Always consumes [frame]: images decoded for it are recycled even when the apply fails. */
    fun apply(frame: GraphicsFrame): GraphicsResult = try { applyFrame(frame) } finally { frame.release(); publish() }

    private fun applyFrame(frame: GraphicsFrame): GraphicsResult {
        val visible = frame.placements.mapTo(hashSetOf()) { it.id }
        fun live(id: String) = id in visible || id in frame.retained
        forgotten.retainAll { live(it) }
        rejected.retainAll { live(it) }
        frame.omitted.filterTo(forgotten) { live(it) }
        val additions = frame.assets.filter { it.id in visible && it.id !in textures && it.id !in rejected }
        val cost = additions.sumOf { it.cost }
        fun evict(predicate: (String) -> Boolean) {
            val it = textures.iterator()
            while (it.hasNext()) {
                val (id, entry) = it.next()
                if (!predicate(id)) continue
                entry.delete(); bytes -= entry.asset.cost; it.remove()
                if (id in frame.retained) forgotten.add(id)
            }
        }
        evict { !live(it) }
        evict { it !in visible && (bytes + cost > GRAPHICS_CACHE_BYTES || textures.size + additions.size > GRAPHICS_CACHE_ASSETS) }
        val loaded = hashSetOf<String>()
        for (asset in additions) {
            if (bytes + asset.cost > GRAPHICS_CACHE_BYTES || textures.size >= GRAPHICS_CACHE_ASSETS) {
                forgotten.add(asset.id)
                continue
            }
            val texture = upload(asset, frame)
            if (texture == null) { rejected.add(asset.id); continue }
            textures[asset.id] = texture
            loaded.add(asset.id)
            forgotten.remove(asset.id)
            bytes += asset.cost
        }
        for (asset in frame.assets) if (asset.id in frame.retained && asset.id !in visible && asset.id !in textures) {
            forgotten.add(asset.id)
        }
        val draws = if (frame.visible) frame.placements.sortedBy { it.z }.mapNotNull { p ->
            val image = textures[p.id] ?: return@mapNotNull null
            val (w, h) = image.asset.width to image.asset.height
            if (p.sourceX >= w || p.sourceY >= h) return@mapNotNull null
            intArrayOf(image.name, image.asset.format, p.z, p.col, p.row, p.cols, p.rows, p.sourceX, p.sourceY,
                p.sourceWidth, p.sourceHeight, p.offsetX, p.offsetY, frame.scene.cellWidth, frame.scene.cellHeight, w, h)
        } else emptyList()
        val packed = IntArray(draws.size * 17)
        draws.forEachIndexed { index, draw -> draw.copyInto(packed, index * 17) }
        NativeBridge.graphics(packed)
        val missing = visible.filterTo(hashSetOf()) { it !in textures && it !in rejected && it in forgotten }
        return GraphicsResult(if (frame.more) emptySet() else missing,
            missing.isNotEmpty() || visible.any { it in rejected }, loaded)
    }

    private fun upload(asset: GraphicsAsset, frame: GraphicsFrame): Texture? {
        val names = IntArray(1)
        glGenTextures(1, names, 0)
        val name = names[0]
        if (name == 0) return null
        val texture = Texture(name, asset)
        var uploaded = false
        try {
            glBindTexture(GL_TEXTURE_2D, name)
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR)
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR)
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE)
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE)
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1)
            if (asset.format == 2) {
                // Usually decoded while parsing. Otherwise decode here, one bitmap at a time.
                val image = frame.takeDecoded(asset) ?: run {
                    if (frame.pngRejected(asset)) return null
                    val png = frame.assetBytes(asset)
                    if (!asset.hasPngHeader(png)) return null
                    AndroidPngDecoder.decode(png, asset)
                } ?: return null
                try { image.upload() } finally { image.recycle() }
            } else {
                val bytes = frame.assetBytes(asset)
                val format = if (asset.format == 0) GL_RGB else GL_RGBA
                val storage = if (asset.format == 0) GL_RGB8 else GL_RGBA8
                glTexImage2D(GL_TEXTURE_2D, 0, storage, asset.width, asset.height, 0, format, GL_UNSIGNED_BYTE,
                    ByteBuffer.wrap(bytes, asset.offset, asset.length))
            }
            uploaded = glGetError() == GL_NO_ERROR
            return texture.takeIf { uploaded }
        } catch (_: RuntimeException) {
            return null
        } catch (_: OutOfMemoryError) {
            return null
        } finally { if (!uploaded) texture.delete() }
    }
}
