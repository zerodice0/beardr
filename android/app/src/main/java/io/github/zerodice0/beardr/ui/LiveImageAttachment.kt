package io.github.zerodice0.beardr.ui

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.platform.LocalContext
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.GatewayFailure
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.ByteArrayOutputStream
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
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        val target = pickingFor
        pickingFor = null
        if (uri != null && target != null && target == selected) {
            workingFor = target
            scope.launch {
                message = "이미지를 올리는 중입니다."
                try {
                    val bytes = withContext(Dispatchers.IO) { readImage(context.contentResolver, uri) }
                    // The picker can cover the activity, which intentionally detaches the terminal.
                    // Wait for the same pane to regain a writer instead of sending to a different pane.
                    val upload = withTimeoutOrNull(7000) {
                        snapshotFlow { selected == target && terminal.canAttachImage }.first { it }
                        terminal.imageTarget()
                    } ?: throw IOException()
                    val fallback = upload(bytes)
                    if (selected == target) message = if (fallback)
                        "게이트웨이 상태 폴더에 이미지를 저장하고 경로를 넣었습니다."
                    else "입력 줄에 이미지 경로를 넣었습니다."
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failed: GatewayFailure) {
                    if (selected == target) message = failed.guidance
                } catch (_: Exception) {
                    if (selected == target) message = "이미지를 첨부하지 못했습니다. 연결 상태를 확인하세요."
                } finally {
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
    return ImageAttachment(terminal.canAttachImage, pickingFor != null || workingFor != null, message) {
        if (terminal.canAttachImage && pickingFor == null && workingFor == null) {
            pickingFor = selected
            picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
        }
    }
}

private fun readImage(resolver: android.content.ContentResolver, uri: Uri): ByteArray {
    val source = resolver.openInputStream(uri) ?: throw IOException()
    return source.use {
        val output = ByteArrayOutputStream()
        val block = ByteArray(8192)
        while (true) {
            val count = source.read(block)
            if (count < 0) break
            if (output.size() + count > Gateway.MAX_IMAGE_BYTES) throw GatewayFailure("image_too_large", "이미지는 32 MiB 이하만 보낼 수 있습니다.")
            output.write(block, 0, count)
        }
        output.toByteArray()
    }
}
