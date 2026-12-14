package io.github.zerodice0.beardr.push

import android.Manifest
import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.KeyguardManager
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import io.github.zerodice0.beardr.BuildConfig
import io.github.zerodice0.beardr.MainActivity
import io.github.zerodice0.beardr.R
import io.github.zerodice0.beardr.connection.AppSignature
import io.github.zerodice0.beardr.connection.ApprovalPreview
import io.github.zerodice0.beardr.connection.ApprovalResult
import io.github.zerodice0.beardr.connection.ApprovalSendGuard
import io.github.zerodice0.beardr.connection.ApprovalTarget
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.GatewayFailure
import io.github.zerodice0.beardr.connection.GatewayRoutes
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.SignedGatewayAuth
import io.github.zerodice0.beardr.overview.AgentOverview
import io.github.zerodice0.beardr.storage.CredentialCipher
import io.github.zerodice0.beardr.storage.IdentityStore
import io.github.zerodice0.beardr.storage.LastPane
import io.github.zerodice0.beardr.storage.StoredCredential
import io.github.zerodice0.beardr.storage.toHex
import java.security.MessageDigest
import java.util.UUID
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import org.json.JSONObject

internal interface PushTokenSource {
    suspend fun token(): String
    suspend fun stop()
}

internal data class PushStatus(val linked: Boolean, val retryAt: Long, val limited: Boolean, val block: PushBlock?, val sendRetryAt: Long?)

private const val APPROVAL_REVIEW = "io.github.zerodice0.beardr.PUSH_APPROVAL_REVIEW"

internal fun approvalReviewAction(context: Context, sealedTarget: String): Notification.Action {
    val launch = Intent(context, ApprovalActivity::class.java).setAction(APPROVAL_REVIEW)
        // Android matches PendingIntents without comparing extras. Keep each posted action separate.
        .setData(Uri.parse("beardr-approval-review:${UUID.randomUUID()}"))
        // Start a fresh standard Activity if the previous review is still showing a status.
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP).putExtra("target", sealedTarget)
    // Opening a review has no decision side effect. The decision itself is reserved before sending.
    val pending = PendingIntent.getActivity(context, 0, launch, PendingIntent.FLAG_IMMUTABLE)
    return Notification.Action.Builder(null, "내용 확인", pending).apply {
        if (Build.VERSION.SDK_INT >= 31) setAuthenticationRequired(true)
    }.build()
}

internal class AndroidPush private constructor(private val context: Context) {
    private val identity = IdentityStore(context)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mutableStatus = MutableStateFlow(emptyMap<String, PushStatus>())
    val status = mutableStatus.asStateFlow()
    private val disk = PushDisk(context, ::publish)
    private val state = disk.state
    private val approvalAttempts by lazy { context.getSharedPreferences("approval-attempts", Context.MODE_PRIVATE) }
    private val approvalLock = Any()
    private val tokens = pushTokenSource(context)
    private val relay = BuildConfig.PUSH_RELAY_ORIGIN.toHttpUrlOrNull()?.let(::HttpPushRelay)
    private val lifecycle = relay?.let { PushLifecycle(state, it, ::now) }
    val available = tokens != null && lifecycle != null
    private val notifications = context.getSystemService(NotificationManager::class.java)
    private val notificationLock = Any()
    private var viewedTags = emptySet<PaneNotificationTags>()
    private val jobs = context.getSystemService(JobScheduler::class.java)
    private val tokenMutex = Mutex()
    private val routeMutex = Mutex()
    private var runningJob = false
    private var scheduledAt: Long? = null

    fun permitted(): Boolean = notifications.areNotificationsEnabled() &&
        (Build.VERSION.SDK_INT < 33 || context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) &&
        notifications.getNotificationChannel(CHANNEL)?.importance != NotificationManager.IMPORTANCE_NONE

    private fun publish(book: PushBook) {
        mutableStatus.value = book.slots.mapValues { (_, slot) -> PushStatus(slot.linked, slot.retryAt, slot.limited, slot.block, slot.sendRetryAt) }
        AgentOverview.get(context).presentationChanged()
    }

    internal fun overviewPushConsent(): Set<String> = if (!available || !permitted())
        emptySet() else state.snapshot().slots.filterValues { it.linked && it.block == null }.keys

    fun start() {
        // Upgrades can leave an old progress notification behind even when push is off.
        runCatching { clearRetiredProgress() }
        if (!available) return
        scope.launch {
            safely {
                publish(state.snapshot())
                schedule()
                // Read the current FCM token for every opted-in host on a cold start as well.
                identity.hosts().forEach { sync(it, recentCheckOk = true) }
                afterChange()
            }
        }
    }

    private fun clearRetiredProgress() = synchronized(notificationLock) {
        notifications.cancel("beardr-overview", 2)
        notifications.activeNotifications.filter { it.id == NOTIFICATION_ID &&
            it.notification.channelId == CHANNEL &&
            it.notification.extras.getString(Notification.EXTRA_TEMPLATE) == "android.app.Notification\$ProgressStyle" }
            .forEach { notifications.cancel(it.tag, it.id) }
    }

    suspend fun enable(host: HostIdentity) {
        if (!available || !permitted()) return
        val credential = identity.load(host) as? StoredCredential.App ?: throw IOException("Host is not paired")
        routeMutex.withLock {
            val routes = GatewayRoutes(identity.hosts(), identity::gatewayId)
            if (routes.group(host).any { CredentialCipher.id(it) in state.snapshot().slots }) return
            state.enable(CredentialCipher.id(host), credential.hostId)
        }
        schedule()
        refresh(host, recentCheckOk = true)
    }

    suspend fun disable(host: HostIdentity) {
        routeMutex.withLock {
            GatewayRoutes(identity.hosts(), identity::gatewayId).group(host).forEach { disableProfile(it) }
        }
    }

    private suspend fun disableProfile(host: HostIdentity) {
        if (CredentialCipher.id(host) !in state.snapshot().slots) return
        deactivate(host)
        scope.launch { safely { deletedAtGateway(host); afterChange() } }
    }

    suspend fun <T> remove(host: HostIdentity, revoke: suspend () -> T): T {
        deactivate(host)
        val manager = lifecycle ?: return revoke()
        val id = CredentialCipher.id(host)
        return try {
            manager.serialized(id) {
                // Device revocation also stops future server sends, but attempt both endpoints.
                try { deleteGatewayLink(host) } catch (_: IOException) { }
                revoke()
            }
        } finally {
            scope.launch { safely { afterChange() } }
        }
    }

    private suspend fun deactivate(host: HostIdentity) {
        val id = CredentialCipher.id(host)
        if (state.snapshot().slots[id] == null) return
        state.disable(id)
        notifications.activeNotifications.filter { it.tag?.startsWith("$id:") == true }
            .forEach { notifications.cancel(it.tag, it.id) }
        schedule()
        scope.launch { safely { stopIfDisabled() } }
    }

    private suspend fun deletedAtGateway(host: HostIdentity) {
        val id = CredentialCipher.id(host)
        lifecycle?.serialized(id) {
            if (state.snapshot().slots[id] == null) try { deleteGatewayLink(host) } catch (_: IOException) { }
        }
    }

    private suspend fun deleteGatewayLink(host: HostIdentity) {
        withTimeoutOrNull(3_000) {
            Gateway(host, SignedGatewayAuth(host, identity)).use { GatewayPushTransport(it).delete() }
        }
    }

    fun refresh(host: HostIdentity, recentCheckOk: Boolean = false, connected: Boolean = false) {
        if (!available) return
        scope.launch { safely { sync(host, recentCheckOk, connected); afterChange() } }
    }

    fun refreshAll() {
        if (!available) return
        scope.launch { safely { identity.hosts().forEach { sync(it) }; afterChange() } }
    }

    private suspend fun stopIfDisabled() = tokenMutex.withLock {
        if (state.snapshot().slots.values.none { it.block == null }) try { tokens?.stop() } catch (_: IOException) { }
    }

    private suspend fun sync(host: HostIdentity, recentCheckOk: Boolean = false, connected: Boolean = false) {
        val id = CredentialCipher.id(host)
        // Old installations may already have two slots before both routes are known.
        routeMutex.withLock {
            val routes = GatewayRoutes(identity.hosts(), identity::gatewayId)
            val owner = routes.notificationHost(host, state.snapshot().slots.keys)
            routes.group(host).filter { it != owner }.forEach { disableProfile(it) }
        }
        val slot = state.snapshot().slots[id] ?: return
        val credential = identity.load(host) as? StoredCredential.App
        if (slot.hostId != credential?.hostId) { state.disable(id); return }
        Gateway(host, SignedGatewayAuth(host, identity)).use { client ->
            lifecycle?.sync(id, credential.hostId, GatewayPushTransport(client), recentCheckOk = recentCheckOk, connected = connected) {
                tokenMutex.withLock {
                    if (state.snapshot().slots[id]?.epoch != slot.epoch) throw IOException("Push was disabled")
                    try { checkNotNull(tokens).token() }
                    catch (error: CancellationException) { throw error }
                    catch (_: Exception) { throw IOException("Firebase token unavailable") }
                }
            }
        }
    }

    private suspend fun afterChange() {
        schedule()
        lifecycle?.cleanup()
        stopIfDisabled()
        schedule()
    }

    // The Firebase overlay declares RECEIVE_BOOT_COMPLETED and the job; other builds never schedule it.
    @SuppressLint("MissingPermission")
    @Synchronized private fun schedule() {
        if (!available || runningJob) return
        val book = state.snapshot()
        val due = (book.slots.values.mapNotNull(PushSlot::jobDueAt) + book.cleanup.values).minOrNull()
        if (due == null) { jobs.cancel(JOB); scheduledAt = null; return }
        if (due == scheduledAt && jobs.getPendingJob(JOB) != null) return
        val info = JobInfo.Builder(JOB, ComponentName(context, PushRetryJob::class.java))
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setPersisted(true)
            .setMinimumLatency(((due - now()).coerceAtLeast(0)) * 1000).build()
        if (jobs.schedule(info) == JobScheduler.RESULT_SUCCESS) scheduledAt = due
    }

    @Synchronized fun runRetryJob(done: () -> Unit): Job {
        runningJob = true
        scheduledAt = null
        return scope.launch {
            safely {
                val book = state.snapshot()
                val hosts = identity.hosts()
                hosts.filter { host -> book.slots[CredentialCipher.id(host)]?.jobDueAt()?.let { it <= now() } == true }
                    .forEach { sync(it, recentCheckOk = true) }
                val ids = hosts.map(CredentialCipher::id).toSet()
                (book.slots.keys - ids).forEach(state::disable)
                lifecycle?.cleanup()
                stopIfDisabled()
            }
            done()
            finishRetryJob()
        }
    }

    @Synchronized fun finishRetryJob() {
        runningJob = false
        runCatching { schedule() }
    }

    fun receive(id: String, ciphertext: String) {
        if (!available) return
        runCatching {
            receivePush(state, id, ciphertext, now()) { localId, slot, message ->
                val hosts = identity.hosts()
                val host = hosts.firstOrNull { CredentialCipher.id(it) == localId } ?: return@receivePush
                val owner = GatewayRoutes(hosts, identity::gatewayId).notificationHost(host, state.snapshot().slots.keys)
                if (owner != host) return@receivePush
                if ((identity.load(host) as? StoredCredential.App)?.hostId != slot.hostId) return@receivePush
                // Process the individual alert, then refresh the overview even for silent transitions.
                try { show(localId, host.origin, slot, message) } finally {
                    AgentOverview.get(context).verifiedPush(host, slot.hostId, message.machine, message.pane, message.state, message.changedUs)
                }
            }
        }
    }

    fun viewing(host: HostIdentity?, panes: List<Pane>, revisit: Boolean) {
        if (!available) return
        val tags = if (host == null) emptySet() else panes.mapTo(mutableSetOf()) {
            paneNotificationTags(CredentialCipher.id(host), it.host, it.id)
        }
        synchronized(notificationLock) {
            if (tags == viewedTags && !revisit) return
            viewedTags = tags
            tags.forEach {
                notifications.cancel(it.pane, NOTIFICATION_ID)
                notifications.cancel(it.summary, NOTIFICATION_ID)
            }
        }
    }

    // POST_NOTIFICATIONS is declared only in the Firebase overlay; receive() also checks availability.
    @SuppressLint("NotificationPermission")
    private fun show(localId: String, hostLabel: String, slot: PushSlot, message: PushMessage) {
        // A delayed start from the old delivery mode is only a refresh signal. It may be
        // older than a standard alert, which carries no comparable state timestamp.
        if (message.state == "working") return
        val tag = notificationTag(localId, message.tag)
        if (message.state == "cancel") {
            synchronized(notificationLock) { notifications.cancel(tag, NOTIFICATION_ID) }
            return
        }
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "pane 알림", NotificationManager.IMPORTANCE_DEFAULT))
        if (!permitted()) return
        val target = JSONObject().put("localId", localId).put("epoch", slot.epoch).put("id", slot.registration?.relay?.id)
            .put("machine", message.machine).put("pane", message.pane)
        val launch = Intent(context, MainActivity::class.java).setAction(TAP).setData(Uri.parse("beardr-push:$tag"))
            .putExtra("target", disk.seal("tap", target).toString()).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val pending = PendingIntent.getActivity(context, 0, launch, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        val publicVersion = Notification.Builder(context, CHANNEL).setSmallIcon(R.drawable.ic_push)
            .setContentTitle("beardr · 알림").setContentIntent(pending).setAutoCancel(true)
            .setVisibility(Notification.VISIBILITY_PUBLIC).build()
        val builder = Notification.Builder(context, CHANNEL).setSmallIcon(R.drawable.ic_push)
            .setContentTitle(message.title).setContentText(message.body).setSubText(hostLabel)
            .setContentIntent(pending).setAutoCancel(true).setPublicVersion(publicVersion)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
        message.approval?.takeIf { message.machine != null && message.pane != null && it.active(System.currentTimeMillis()) }?.let { offer ->
            // The review action stays private and expires with the request.
            builder.setTimeoutAfter((offer.expiresAtMs - System.currentTimeMillis()).coerceAtLeast(1))
            val sealed = disk.seal(APPROVAL_SEAL, JSONObject(target.toString()).put("requestId", offer.requestId)
                .put("expiresAtMs", offer.expiresAtMs)).toString()
            builder.addAction(approvalReviewAction(context, sealed))
        }
        val notification = builder.build()
        // Serialize posting with the view transition so a racing delivery cannot outlive its cancellation.
        synchronized(notificationLock) {
            if (viewedTags.any { it.suppresses(tag) }) return
            if (Build.VERSION.SDK_INT < 33 || context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED) notifications.notify(tag, NOTIFICATION_ID, notification)
        }
    }

    private fun unlocked(): Boolean {
        val keyguard = context.getSystemService(KeyguardManager::class.java) ?: return false
        return !keyguard.isKeyguardLocked && !keyguard.isDeviceLocked
    }

    private fun guard(target: ApprovalTarget, foreground: () -> Boolean) = ApprovalSendGuard {
        when (approvalGate(foreground() && unlocked(), System.currentTimeMillis(), target.expiresAtMs)) {
            ApprovalGate.Locked -> throw GatewayFailure("approval_locked", ApprovalOutcome.Locked.message)
            ApprovalGate.Expired -> throw GatewayFailure("approval_expired", ApprovalOutcome.Expired.message)
            ApprovalGate.Go -> Unit
        }
    }

    private fun approvalSource(intent: Intent): ApprovalSource? {
        if (!available || intent.action != APPROVAL_REVIEW) return null
        val raw = intent.getStringExtra("target")?.takeIf { it.length <= 8192 } ?: return null
        val data = disk.open(APPROVAL_SEAL, JSONObject(raw))
        val localId = data.getString("localId")
        val hosts = identity.hosts()
        val host = hosts.firstOrNull { CredentialCipher.id(it) == localId } ?: return null
        val slot = state.snapshot().slots[localId]?.takeIf { it.linked && it.epoch == data.getString("epoch") &&
            it.registration?.relay?.id == data.getString("id") } ?: return null
        if ((identity.load(host) as? StoredCredential.App)?.hostId != slot.hostId) return null
        val target = ApprovalTarget(data.getString("machine"), data.getString("pane"), data.getString("requestId"),
            data.getLong("expiresAtMs"))
        if (target.host != "local" || target.pane.isBlank() || !AppSignature.hex(target.requestId, 32)) return null
        val gatewayId = identity.gatewayId(host)
        val routes = GatewayRoutes(hosts, identity::gatewayId).attempts(host)
        return ApprovalSource(listOf(host) + routes.filter { it != host }, gatewayId, target)
    }

    private class ApprovalSource(val routes: List<HostIdentity>, val gatewayId: String?, val target: ApprovalTarget)

    // Retain only a hash of the random request id and its expiry. A process restart must not
    // allow an old notification to resend an ambiguous decision. Reserve before network I/O.
    private fun approvalKey(target: ApprovalTarget) =
        MessageDigest.getInstance("SHA-256").digest(target.requestId.encodeToByteArray()).toHex()

    private fun reserveDecision(target: ApprovalTarget): Boolean = synchronized(approvalLock) {
        val key = approvalKey(target)
        if (approvalAttempts.contains(key)) return@synchronized false
        val now = System.currentTimeMillis()
        if (now >= target.expiresAtMs) return@synchronized false
        val editor = approvalAttempts.edit()
        approvalAttempts.all.forEach { (id, expiry) -> if (expiry is Long && expiry <= now) editor.remove(id) }
        editor.putLong(key, target.expiresAtMs).commit()
    }

    suspend fun review(intent: Intent, foreground: () -> Boolean): ApprovalReviewResult = try {
        if (!foreground() || !unlocked()) ApprovalOutcome.Locked else loadReview(intent, foreground)
    } catch (error: CancellationException) {
        throw error
    } catch (error: GatewayFailure) {
        approvalFailure(error, decision = false)
    } catch (_: IOException) {
        ApprovalOutcome.Failed
    } catch (_: Exception) {
        ApprovalOutcome.Invalid
    }

    private suspend fun loadReview(intent: Intent, foreground: () -> Boolean): ApprovalReviewResult {
        val source = approvalSource(intent) ?: return ApprovalOutcome.Invalid
        val check = guard(source.target, foreground)
        check.check()
        if (approvalAttempts.contains(approvalKey(source.target))) return ApprovalOutcome.OutcomeUnknown
        return firstReachableAnswer(source.routes) { route ->
            val credential = identity.load(route) as? StoredCredential.App ?: return@firstReachableAnswer ApprovalOutcome.Invalid
            Gateway(route, SignedGatewayAuth(route, identity), expectedGatewayId = source.gatewayId).use { client ->
                if (!client.refreshCapabilitiesIfReachable(check)) return@firstReachableAnswer null
                when (val result = client.previewApproval(source.target, check)) {
                    is ApprovalPreview -> {
                        check.check()
                        ApprovalReview(result.tool, result.detail, ReviewedApproval(route, client.gatewayId, credential.deviceId, result.decision))
                    }
                    is ApprovalResult -> approvalOutcome(result, approve = false)
                }
            }
        }
    }

    suspend fun decide(intent: Intent, review: ReviewedApproval, approve: Boolean, foreground: () -> Boolean): ApprovalOutcome = try {
        if (!foreground() || !unlocked()) ApprovalOutcome.Locked else submitDecision(intent, review, approve, foreground)
    } catch (error: CancellationException) {
        throw error
    } catch (error: GatewayFailure) {
        approvalFailure(error, decision = true)
    } catch (_: Exception) {
        ApprovalOutcome.OutcomeUnknown
    }

    private suspend fun submitDecision(intent: Intent, review: ReviewedApproval, approve: Boolean,
        foreground: () -> Boolean): ApprovalOutcome {
        val source = approvalSource(intent) ?: return ApprovalOutcome.Invalid
        val routedCredential = identity.load(review.route) as? StoredCredential.App ?: return ApprovalOutcome.Invalid
        if (source.target != review.decision.target || review.route !in source.routes ||
            (source.gatewayId != null && source.gatewayId != review.gatewayId) ||
            routedCredential.deviceId != review.deviceId) return ApprovalOutcome.Invalid
        val check = guard(source.target, foreground)
        check.check()
        // No route change for a reviewed decision. Recheck the signed gateway identity and
        // capability on the same path before the only POST that can carry the decision.
        Gateway(review.route, SignedGatewayAuth(review.route, identity), expectedGatewayId = review.gatewayId).use { client ->
            if (!client.refreshCapabilitiesIfReachable(check)) return ApprovalOutcome.Failed
            if (!client.supportsApprovalReview) return ApprovalOutcome.Unsupported
            currentCoroutineContext().ensureActive()
            check.check()
            if (!reserveDecision(source.target)) return ApprovalOutcome.OutcomeUnknown
            val result = client.decideApproval(review.decision, approve, check)
            // The extension may have applied it before the socket reply disappeared.
            return if (result == ApprovalResult.Unavailable) ApprovalOutcome.OutcomeUnknown else approvalOutcome(result, approve)
        }
    }

    private fun approvalFailure(error: GatewayFailure, decision: Boolean) = when (error.code) {
        "approval_locked" -> ApprovalOutcome.Locked
        "approval_expired" -> ApprovalOutcome.Expired
        "unauthenticated", "app_repair_required", "device_key_unavailable", "gateway_identity_changed" -> ApprovalOutcome.RouteRefused
        else -> if (decision) ApprovalOutcome.OutcomeUnknown else ApprovalOutcome.Failed
    }

    private fun approvalOutcome(result: ApprovalResult, approve: Boolean) = when (result) {
        ApprovalResult.Applied -> if (approve) ApprovalOutcome.Approved else ApprovalOutcome.Denied
        ApprovalResult.Stale -> ApprovalOutcome.Stale
        ApprovalResult.InputHeld -> ApprovalOutcome.InputHeld
        ApprovalResult.Unavailable -> ApprovalOutcome.Unavailable
        ApprovalResult.Unsupported -> ApprovalOutcome.Unsupported
        ApprovalResult.Unreviewable -> ApprovalOutcome.Unreviewable
    }

    fun tap(intent: Intent): LastPane? {
        if (!available || intent.action != TAP) return null
        return runCatching {
            val raw = intent.getStringExtra("target")?.takeIf { it.length <= 8192 } ?: return null
            val target = disk.open("tap", JSONObject(raw))
            val localId = target.getString("localId")
            val slot = state.snapshot().slots[localId]?.takeIf { it.linked && it.epoch == target.getString("epoch") &&
                it.registration?.relay?.id == target.getString("id") } ?: return null
            val host = identity.hosts().firstOrNull { CredentialCipher.id(it) == localId } ?: return null
            if ((identity.load(host) as? StoredCredential.App)?.hostId != slot.hostId) return null
            LastPane(localId, target.optString("machine"), target.optString("pane"), exact = true)
        }.getOrNull()
    }

    private suspend fun safely(action: suspend () -> Unit) {
        try { action() } catch (error: CancellationException) { throw error } catch (_: Exception) { }
    }

    companion object {
        private const val CHANNEL = "beardr-pane"
        private const val NOTIFICATION_ID = 1
        private const val JOB = 0x626561
        internal const val TAP = "io.github.zerodice0.beardr.PUSH_TAP"
        private const val APPROVAL_SEAL = "approval-review"
        private fun now() = System.currentTimeMillis() / 1000
        @SuppressLint("StaticFieldLeak") // Holds the application context, not an activity.
        @Volatile private var instance: AndroidPush? = null
        @Synchronized fun get(context: Context): AndroidPush = instance ?: AndroidPush(context.applicationContext).also { instance = it }
    }
}

class PushRetryJob : JobService() {
    private var work: Job? = null
    override fun onStartJob(params: JobParameters): Boolean {
        work = AndroidPush.get(this).runRetryJob { jobFinished(params, false) }
        return true
    }
    override fun onStopJob(params: JobParameters): Boolean {
        work?.cancel()
        AndroidPush.get(this).finishRetryJob()
        return true
    }
}
