package io.github.zerodice0.beardr.push

import android.app.Activity
import android.os.Bundle
import android.widget.Toast
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import io.github.zerodice0.beardr.connection.GatewayFailure
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal enum class ApprovalGate { Go, Locked, Expired }

/** A decision leaves the phone only from an unlocked device and only while the offered request can still be live. */
internal fun approvalGate(unlocked: Boolean, nowMs: Long, expiresAtMs: Long): ApprovalGate = when {
    !unlocked -> ApprovalGate.Locked
    nowMs >= expiresAtMs -> ApprovalGate.Expired
    else -> ApprovalGate.Go
}

/**
 * Runs [attempt] on each route in order and returns the first answer. An attempt returns null only
 * when its route could not be reached before anything was sent, so the next route may take over.
 * An answer, or a thrown failure such as a refusal or an unclear delivery, ends the loop: a
 * decision that may already have left the phone is never sent a second time.
 */
internal suspend fun <R, T : Any> firstReachableAnswer(routes: List<R>, attempt: suspend (R) -> T?): T {
    for (route in routes) {
        currentCoroutineContext().ensureActive()
        attempt(route)?.let { return it }
    }
    throw GatewayFailure("approval_route_unreachable", "같은 게이트웨이의 어느 경로로도 연결하지 못했습니다.")
}

internal enum class ApprovalOutcome(val message: String) {
    Approved("승인했습니다."),
    Denied("거부했습니다."),
    Locked("기기를 잠금 해제한 뒤 다시 누르세요."),
    Expired("요청 시간이 지났습니다."),
    Stale("요청이 이미 끝났거나 바뀌었습니다. 처리하지 않았습니다."),
    InputHeld("다른 기기가 이 pane에 입력 중이라 처리하지 않았습니다."),
    Unavailable("에이전트가 응답하지 않아 처리하지 않았습니다."),
    Unsupported("게이트웨이가 승인 동작을 지원하지 않습니다."),
    Failed("게이트웨이에 연결하지 못해 처리하지 않았습니다."),
    Invalid("처리할 수 없는 요청입니다."),
}

/**
 * Receives a tap on an approval notification action. It shows nothing of its own: it runs the
 * decision, reports the outcome in a toast and finishes. It is not exported, so only the
 * notification's immutable intent can reach it.
 */
class ApprovalActivity : Activity() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // A repeated delivery of the same intent after a recreation must not decide a second time.
        if (savedInstanceState != null) { finish(); return }
        val push = AndroidPush.get(this)
        val intent = intent
        scope.launch {
            val outcome = withContext(Dispatchers.IO) { push.decide(intent) }
            Toast.makeText(applicationContext, outcome.message, Toast.LENGTH_LONG).show()
            finish()
        }
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }
}
