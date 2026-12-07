package io.github.zerodice0.beardr.push

import android.content.Context
import com.google.android.gms.tasks.Task
import com.google.firebase.installations.FirebaseInstallations
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import io.github.zerodice0.beardr.ui.CrashConsent
import io.github.zerodice0.beardr.ui.CrashReporting
import io.github.zerodice0.beardr.ui.FirebaseStartup
import java.io.IOException
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull

internal fun pushTokenSource(context: Context): PushTokenSource? = object : PushTokenSource {
    private val prefs = context.getSharedPreferences("beardr-push-firebase", Context.MODE_PRIVATE)

    private fun messaging(): FirebaseMessaging {
        CrashReporting(context).restore()
        FirebaseStartup.start(context, CrashConsent.OFF)
        return FirebaseMessaging.getInstance()
    }

    override suspend fun token(): String {
        check(prefs.edit().putBoolean("token_requested", true).commit())
        // Request the token explicitly. Persistent Firebase auto-init could otherwise start
        // a token refresh before beardr has reloaded its opt-in state after a process death.
        return withTimeoutOrNull(12_000) { messaging().token.awaitPushTask() } ?: throw IOException("Firebase token timed out")
    }

    override suspend fun stop() {
        if (!prefs.getBoolean("token_requested", false)) return
        val messaging = messaging()
        messaging.isAutoInitEnabled = false
        val tokenDeleted = try {
            withTimeoutOrNull(12_000) { messaging.deleteToken().awaitPushTask(); true } == true
        } catch (_: IOException) { false }
        val installationDeleted = withTimeoutOrNull(12_000) {
            FirebaseInstallations.getInstance().delete().awaitPushTask()
            true
        } == true
        if (tokenDeleted && installationDeleted) check(prefs.edit().remove("token_requested").commit())
    }
}

private suspend fun <T> Task<T>.awaitPushTask(): T = suspendCancellableCoroutine { continuation ->
    addOnCompleteListener { task ->
        if (task.isSuccessful) continuation.resume(task.result)
        else continuation.resumeWithException(IOException("Firebase token operation failed"))
    }
}

class FirebasePushService : FirebaseMessagingService() {
    override fun onNewToken(token: String) { AndroidPush.get(this).refreshAll() }
    override fun onMessageReceived(message: RemoteMessage) {
        val id = message.data["registration_id"] ?: return
        val ciphertext = message.data["ciphertext"] ?: return
        AndroidPush.get(this).receive(id, ciphertext)
    }
}
