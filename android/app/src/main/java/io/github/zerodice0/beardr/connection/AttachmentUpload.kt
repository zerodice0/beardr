package io.github.zerodice0.beardr.connection

import java.io.File
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.TimeUnit
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody
import okio.BufferedSink
import okio.ByteString.Companion.toByteString

internal enum class AttachmentKind(val maxBytes: Long, val label: String) {
    Image(32L * 1024 * 1024, "이미지"),
    Video(200L * 1024 * 1024, "영상");

    fun tooLarge() = when (this) {
        Image -> GatewayFailure("image_too_large", "이미지는 32 MiB 이하만 보낼 수 있습니다.")
        Video -> GatewayFailure("video_too_large", "영상은 200 MiB 이하만 보낼 수 있습니다.")
    }

    companion object {
        private val videos = setOf("video/mp4", "video/quicktime", "video/webm")
        private val extensions = setOf("mp4", "mov", "webm")

        fun recognize(type: String?, name: String?): AttachmentKind {
            val mime = type?.lowercase(Locale.ROOT)
            val generic = mime.isNullOrEmpty() || mime == AppSignature.OCTETS
            val suffix = name?.substringAfterLast('.', "")?.lowercase(Locale.ROOT)
            if (mime in videos || (generic && suffix in extensions)) return Video
            if (mime?.startsWith("video/") == true) throw GatewayFailure("invalid_video_format", "MP4, MOV, WebM만 영상으로 첨부할 수 있습니다.")
            return Image
        }
    }
}

internal fun videoUnsupported() = GatewayFailure("video_unsupported", "이 PC의 beardr를 업데이트하면 영상을 첨부할 수 있습니다.")

internal class AttachmentUpload private constructor(
    private val file: File, val kind: AttachmentKind, val length: Long, val digest: String,
) {
    fun requestBody(progress: (Long, Long) -> Unit): RequestBody = object : RequestBody() {
        // A rejected nonce can make the signing interceptor explicitly replay this body.
        private var reported = 0L

        override fun contentType() = AppSignature.OCTETS.toMediaType()
        override fun contentLength() = length
        override fun isOneShot() = true
        override fun writeTo(sink: BufferedSink) {
            file.inputStream().use { source ->
                val buffer = ByteArray(64 * 1024)
                var sent = 0L
                while (sent < length) {
                    val count = source.read(buffer, 0, minOf(buffer.size.toLong(), length - sent).toInt())
                    if (count < 0) throw IOException("Attachment cache ended early")
                    sink.write(buffer, 0, count)
                    sent += count
                    if (sent > reported) {
                        reported = sent
                        progress(sent, length)
                    }
                }
                if (source.read() != -1) throw IOException("Attachment cache changed")
            }
        }
    }

    companion object {
        // Leave recent files alone: another activity could still be preparing or uploading one.
        fun removeStaleCache(cache: File, now: Long = System.currentTimeMillis()) {
            val cutoff = now - TimeUnit.HOURS.toMillis(24)
            cache.listFiles()?.forEach { file ->
                if (file.name.startsWith("attachment-") && file.name.endsWith(".upload") &&
                    file.isFile && file.lastModified() in 1 until cutoff) file.delete()
            }
        }

        // The caller owns the cache file throughout the coroutine, including preparation failures.
        fun prepare(file: File, source: InputStream, kind: AttachmentKind, active: () -> Unit): AttachmentUpload {
            val hash = MessageDigest.getInstance("SHA-256")
            var length = 0L
            file.outputStream().use { sink ->
                val buffer = ByteArray(64 * 1024)
                while (true) {
                    active()
                    val count = source.read(buffer)
                    if (count < 0) break
                    if (count > kind.maxBytes - length) throw kind.tooLarge()
                    sink.write(buffer, 0, count)
                    hash.update(buffer, 0, count)
                    length += count
                }
            }
            return AttachmentUpload(file, kind, length, AppSignature.digestHeader(hash.digest().toByteString()))
        }
    }
}
