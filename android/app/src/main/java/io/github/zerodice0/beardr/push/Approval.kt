package io.github.zerodice0.beardr.push

import android.app.Activity
import android.app.KeyguardManager
import android.os.Build
import android.os.Bundle
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import io.github.zerodice0.beardr.R
import io.github.zerodice0.beardr.connection.ApprovalPreview
import io.github.zerodice0.beardr.connection.GatewayFailure
import io.github.zerodice0.beardr.connection.HostIdentity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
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

internal sealed interface ApprovalReviewResult
internal class ApprovalReview(val tool: String, val detail: String, val selection: ReviewedApproval) : ApprovalReviewResult
internal class ReviewedApproval(val route: HostIdentity, val gatewayId: String?, val deviceId: String,
    val decision: ApprovalPreview.DecisionTarget)

internal enum class ApprovalOutcome(val message: String) : ApprovalReviewResult {
    Approved("승인했습니다."),
    Denied("거부했습니다."),
    Locked("기기를 잠금 해제한 뒤 다시 누르세요."),
    Expired("요청 시간이 지났습니다."),
    Stale("요청이 이미 끝났거나 바뀌었습니다. 처리하지 않았습니다."),
    InputHeld("다른 기기가 이 pane에 입력 중이라 처리하지 않았습니다."),
    Unavailable("에이전트가 응답하지 않아 처리하지 않았습니다."),
    Unsupported("이 경로는 앱에서 요청을 검토하는 기능을 지원하지 않습니다. 터미널에서 처리하세요."),
    Unreviewable("요청 전체를 안전하게 표시할 수 없습니다. 터미널에서 처리하세요."),
    Failed("게이트웨이와 통신하지 못했습니다. 터미널에서 요청을 확인하세요."),
    RouteRefused("이 접속 경로의 인증이나 게이트웨이 신원을 확인하지 못했습니다. 터미널에서 처리하세요."),
    OutcomeUnknown("결과를 확인할 수 없습니다. 앱에서 다시 보내지 말고 터미널에서 상태를 확인하세요."),
    Invalid("처리할 수 없는 요청입니다."),
}

/** A reversible display of the original, never a normalized or truncated substitute. */
internal fun approvalDisplay(value: String): String = buildString {
    var i = 0
    while (i < value.length) {
        val codePoint = Character.codePointAt(value, i)
        when (codePoint) {
            '\\'.code -> append("\\\\")
            '\n'.code -> append("\\n\n")
            // Precomposed Hangul is visible, left-to-right, and distinct from ASCII syntax.
            in 0x20..0x7e, in 0xac00..0xd7a3 -> append(codePoint.toChar())
            else -> append("\\u{").append(codePoint.toString(16).uppercase()).append('}')
        }
        i += Character.charCount(codePoint)
    }
}

/** Only a current, fully rendered review can be consumed, and only once per activity. */
internal class ApprovalSelection<T : Any>(submitted: Boolean = false) {
    var submitted = submitted
        private set
    private var displayed: Pair<T, Long>? = null

    fun show(value: T, expiresAtMs: Long) { if (!submitted) displayed = value to expiresAtMs }
    fun clear() { displayed = null }
    fun take(unlocked: Boolean, nowMs: Long): T? {
        val (review, expiresAtMs) = displayed ?: return null
        clear()
        if (submitted || approvalGate(unlocked, nowMs, expiresAtMs) != ApprovalGate.Go) return null
        submitted = true
        return review
    }
}

class ApprovalActivity : Activity() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var selection: ApprovalSelection<ReviewedApproval>
    private lateinit var panel: LinearLayout
    private var reviewJob: Job? = null
    private var decisionJob: Job? = null
    private var resumed = false
    private var outcome: ApprovalOutcome? = null
    @Volatile private var foreground = false
    @Volatile private var foregroundSession = 0L

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        selection = ApprovalSelection(savedInstanceState?.getBoolean("submitted") == true)
        if (selection.submitted) outcome = ApprovalOutcome.OutcomeUnknown
        val scroll = ScrollView(this).apply {
            isSaveEnabled = false
            isFillViewport = true
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                importantForContentCapture = View.IMPORTANT_FOR_CONTENT_CAPTURE_NO_EXCLUDE_DESCENDANTS
            }
        }
        panel = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; isSaveEnabled = false }
        scroll.addView(panel)
        setContentView(scroll)
        val margin = (20 * resources.displayMetrics.density).toInt()
        ViewCompat.setOnApplyWindowInsetsListener(scroll) { _, insets ->
            val edges = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            panel.setPadding(margin + edges.left, margin + edges.top, margin + edges.right, margin + edges.bottom)
            insets
        }
        showStatus(outcome?.message ?: "요청 내용을 확인하는 중입니다.")
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        if (hasWindowFocus()) setForeground(true)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (::selection.isInitialized) setForeground(resumed && hasFocus)
    }

    override fun onPause() {
        resumed = false
        setForeground(false)
        super.onPause()
    }

    private fun setForeground(next: Boolean) {
        if (foreground == next) return
        foregroundSession++
        foreground = next
        if (!next) {
            reviewJob?.cancel()
            reviewJob = null
            selection.clear()
            if (selection.submitted && outcome == null) {
                decisionJob?.cancel()
                complete(ApprovalOutcome.OutcomeUnknown)
            } else if (outcome == null) showStatus("요청 내용을 확인하는 중입니다.")
        } else if (!selection.submitted && outcome == null) {
            val session = foregroundSession
            reviewJob = scope.launch {
                val result = withContext(Dispatchers.IO) {
                    AndroidPush.get(this@ApprovalActivity).review(intent) { isForeground(session) }
                }
                if (!isForeground(session)) return@launch
                when (result) {
                    is ApprovalOutcome -> complete(result)
                    is ApprovalReview -> {
                        val expiry = result.selection.decision.target.expiresAtMs
                        when (approvalGate(unlocked(), System.currentTimeMillis(), expiry)) {
                            ApprovalGate.Locked -> complete(ApprovalOutcome.Locked)
                            ApprovalGate.Expired -> complete(ApprovalOutcome.Expired)
                            ApprovalGate.Go -> {
                                showReview(result)
                                selection.show(result.selection, expiry)
                                // Do not hold the detail in the timer's coroutine frame.
                                reviewJob = scope.launch {
                                    delay((expiry - System.currentTimeMillis()).coerceAtLeast(0))
                                    complete(ApprovalOutcome.Expired)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private fun isForeground(session: Long) = foreground && foregroundSession == session

    private fun unlocked(): Boolean = getSystemService(KeyguardManager::class.java)?.let {
        foreground && !it.isDeviceLocked && !it.isKeyguardLocked
    } ?: false

    private fun choose(approve: Boolean) {
        if (selection.submitted) return
        val isUnlocked = unlocked()
        val chosen = selection.take(isUnlocked, System.currentTimeMillis()) ?: run {
            complete(if (isUnlocked) ApprovalOutcome.Expired else ApprovalOutcome.Locked)
            return
        }
        reviewJob?.cancel()
        showStatus("결정을 보내는 중입니다.", canClose = false)
        val session = foregroundSession
        decisionJob = scope.launch {
            val result = withContext(Dispatchers.IO) {
                AndroidPush.get(this@ApprovalActivity).decide(intent, chosen, approve) { isForeground(session) }
            }
            complete(result)
        }
    }

    private fun complete(result: ApprovalOutcome) {
        outcome = result
        selection.clear()
        showStatus(result.message)
    }

    private fun startPanel() {
        panel.removeAllViews()
        text("승인 요청", 24f).setAccessibilityHeadingCompat()
    }

    private fun showStatus(message: String, canClose: Boolean = true) {
        startPanel()
        text(message, 16f)
        if (canClose) button("닫기", ::finish)
    }

    private fun showReview(review: ApprovalReview) {
        startPanel()
        text("실행 내용을 확인한 뒤 승인하거나 거부하세요.", 16f)
        text("도구", 16f).setAccessibilityHeadingCompat()
        code(approvalDisplay(review.tool))
        text("실행 내용", 16f).setAccessibilityHeadingCompat()
        text("""줄바꿈은 \n, 역슬래시는 \\로 표시합니다. 영문·숫자·ASCII 기호와 완성형 한글 이외의 문자는 \u{…}로 표시합니다.""", 14f)
        code(approvalDisplay(review.detail))
        button("승인") { choose(true) }
        button("거부") { choose(false) }
        button("결정하지 않고 닫기", ::finish)
    }

    private fun text(value: String, size: Float, view: TextView = TextView(this)): TextView = view.apply {
        text = value
        textSize = size
        setTextColor(0xffe9f2f5.toInt())
        setPadding(0, 8, 0, 8)
        isSaveEnabled = false
        panel.addView(this)
    }

    private fun TextView.setAccessibilityHeadingCompat() { ViewCompat.setAccessibilityHeading(this, true) }

    private fun code(value: String) {
        val field = layoutInflater.inflate(R.layout.approval_code, panel, false) as TextView
        text(value, 16f, field)
    }

    private fun button(label: String, action: () -> Unit) {
        panel.addView(object : Button(this) {
            override fun onFilterTouchEventForSecurity(event: MotionEvent): Boolean {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                    event.flags and MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED != 0) return false
                return super.onFilterTouchEventForSecurity(event)
            }
        }.apply {
            text = label
            isSaveEnabled = false
            filterTouchesWhenObscured = true
            setOnClickListener { action() }
        })
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putBoolean("submitted", selection.submitted)
        super.onSaveInstanceState(outState)
    }

    override fun onDestroy() {
        foreground = false
        selection.clear()
        scope.cancel()
        super.onDestroy()
    }
}
