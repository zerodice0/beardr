package io.github.zerodice0.beardr.ui

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.platform.LocalContext
import io.github.zerodice0.beardr.connection.AttachmentKind
import io.github.zerodice0.beardr.connection.AttachmentUpload
import io.github.zerodice0.beardr.connection.videoUnsupported
import io.github.zerodice0.beardr.connection.GatewayFailure
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.io.IOException
import androidx.compose.runtime.*
import io.github.zerodice0.beardr.connection.Pane
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
internal fun rememberImageAttachment(terminal: TerminalScreen, pane: Pane?): ImageAttachment {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val selected by rememberUpdatedState(pane?.let { it.host to it.terminal })
    var pickingFor by remember { mutableStateOf<Pair<String, String>?>(null) }
    var workingFor by remember { mutableStateOf<Pair<String, String>?>(null) }
    var message by remember { mutableStateOf<String?>(null) }
    var uploading by remember { mutableStateOf<AttachmentKind?>(null) }
    val progress = remember { MutableStateFlow(-1) }
    val percent by progress.collectAsState()
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        val target = pickingFor
        pickingFor = null
        if (uri != null && target != null && target == selected) {
            workingFor = target
            scope.launch {
                var cached: File? = null
                message = "첨부 파일을 준비하는 중입니다."
                try {
                    val attachment = withContext(Dispatchers.IO) {
                        AttachmentUpload.removeStaleCache(context.cacheDir)
                        val resolver = context.contentResolver
                        val kind = attachmentKind(resolver, uri)
                        if (kind == AttachmentKind.Video && !terminal.supportsVideo()) throw videoUnsupported()
                        val source = resolver.openInputStream(uri) ?: throw IOException()
                        source.use {
                            val file = File.createTempFile("attachment-", ".upload", context.cacheDir)
                            cached = file
                            AttachmentUpload.prepare(file, source, kind) { ensureActive() }
                        }
                    }
                    // The picker can cover the activity, which intentionally detaches the terminal.
                    // Wait for the same pane to regain a writer instead of sending to a different pane.
                    val upload = withTimeoutOrNull(7000) {
                        snapshotFlow { selected == target && terminal.canAttachImage }.first { it }
                        terminal.imageTarget()
                    } ?: throw IOException()
                    val label = attachment.kind.label
                    val objectLabel = if (attachment.kind == AttachmentKind.Video) "영상을" else "이미지를"
                    uploading = attachment.kind
                    val fallback = upload(attachment) { sent, total ->
                        if (total > 0L) progress.value = (sent * 20 / total).toInt() * 5
                    }
                    if (selected == target) message = if (fallback)
                        "게이트웨이 상태 폴더에 ${objectLabel} 저장하고 경로를 넣었습니다."
                    else "입력 줄에 $label 경로를 넣었습니다."
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failed: GatewayFailure) {
                    if (selected == target) message = failed.guidance
                } catch (_: Exception) {
                    if (selected == target) message = "파일을 첨부하지 못했습니다. 연결 상태를 확인하세요."
                } finally {
                    uploading = null
                    progress.value = -1
                    withContext(NonCancellable + Dispatchers.IO) { cached?.delete() }
                    workingFor = null
                    if (selected != target) message = null
                }
            }
        }
    }
    LaunchedEffect(selected) { message = null }
    LaunchedEffect(message, workingFor) {
        if (message != null && workingFor == null) { delay(6000); message = null }
    }
    val status = uploading?.takeIf { workingFor == selected }?.let { kind ->
        val label = if (kind == AttachmentKind.Video) "영상을" else "이미지를"
        when {
            percent == 100 -> "$label 보냈습니다. 호스트 응답을 기다리는 중입니다."
            percent >= 0 -> "$label 올리는 중입니다. ($percent%)"
            else -> "$label 올리는 중입니다."
        }
    } ?: message
    return ImageAttachment(terminal.canAttachImage, pickingFor != null || workingFor != null, status) {
        if (terminal.canAttachImage && pickingFor == null && workingFor == null) {
            pickingFor = selected
            picker.launch(PickVisualMediaRequest(
                if (terminal.supportsVideo()) ActivityResultContracts.PickVisualMedia.ImageAndVideo
                else ActivityResultContracts.PickVisualMedia.ImageOnly))
        }
    }
}

private fun attachmentKind(resolver: ContentResolver, uri: Uri): AttachmentKind {
    val type = resolver.getType(uri)
    val name = if (type.isNullOrEmpty() || type == "application/octet-stream") {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0) else null
        }
    } else null
    return AttachmentKind.recognize(type, name)
}
