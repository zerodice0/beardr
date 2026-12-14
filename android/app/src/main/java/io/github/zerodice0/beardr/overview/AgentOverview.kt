package io.github.zerodice0.beardr.overview

import android.annotation.SuppressLint
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.PersistableBundle
import android.os.SystemClock
import io.github.zerodice0.beardr.MainActivity
import io.github.zerodice0.beardr.connection.ApprovalSendGuard
import io.github.zerodice0.beardr.connection.Gateway
import io.github.zerodice0.beardr.connection.GatewayFailure
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.PaneCatalog
import io.github.zerodice0.beardr.connection.SignedGatewayAuth
import io.github.zerodice0.beardr.connection.lanTransportFailure
import io.github.zerodice0.beardr.push.AndroidPush
import io.github.zerodice0.beardr.storage.CredentialCipher
import io.github.zerodice0.beardr.storage.IdentityStore
import io.github.zerodice0.beardr.storage.StoredCredential
import io.github.zerodice0.beardr.storage.toHex
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.security.MessageDigest

private const val BACKGROUND_GAP_MS = 30_000L
private const val UNCHANGED_SAMPLE_GAP_MS = 60_000L
private const val REFRESH_JOB = 0x62656f
private const val EXPIRY_JOB = 0x626570

internal class AgentOverview private constructor(private val context: Context) {
    private val store = IdentityStore(context)
    private val disk = OverviewDisk(context)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val scheduler = context.getSystemService(JobScheduler::class.java)
    private val lock = Any()
    private val rendering = Any()
    private val state = MutableStateFlow(OverviewView())
    val view = state.asStateFlow()
    private val book by lazy { disk.read().let { restored ->
        restored.items.associateByTo(mutableMapOf()) { it.binding.profile } to
            restored.events.associateByTo(mutableMapOf()) { it.binding to it.key }
    } }
    private val snapshots get() = book.first
    private val hints get() = book.second
    private val listToken by lazy { disk.sealList() }
    private val flights = mutableSetOf<String>()
    private val nextRead = mutableMapOf<String, Long>()
    private var expiry: Long? = null
    private var refreshRunning = false
    private var pendingRefresh = false

    private data class Profile(val host: HostIdentity, val binding: OverviewBinding, val hostId: String)

    private fun profile(host: HostIdentity): Profile? {
        val credential = runCatching { store.load(host) }.getOrNull() as? StoredCredential.App ?: return null
        val id = CredentialCipher.id(host)
        // A LAN address change keeps the profile ID; it must not keep overview targets or capability.
        val binding = OverviewBinding(id, overviewRegistration(host, credential), store.gatewayId(host))
        return Profile(host, binding, credential.hostId)
    }

    // Called while holding lock: allow a gateway ID learned by this repository only for the same credential and path.
    private fun effective(profile: Profile): OverviewBinding = profile.binding.let { binding ->
        val previous = snapshots[binding.profile]?.binding
        if (binding.gatewayId == null && previous?.registration == binding.registration) previous else binding
    }

    fun requestRefresh() {
        presentationChanged()
        synchronized(lock) { scheduleRefreshLocked() }
    }

    private fun scheduleRefreshLocked(delay: Long = 0, retry: Boolean = false, completed: Boolean = false) {
        if (refreshRunning) { pendingRefresh = true; return }
        if (!completed && scheduler.getPendingJob(REFRESH_JOB) != null) return
        val extras = PersistableBundle().apply { putBoolean("retry", retry) }
        scheduler.schedule(JobInfo.Builder(REFRESH_JOB, ComponentName(context, OverviewJob::class.java))
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setMinimumLatency(delay).setExtras(extras).build())
    }

    fun runRefresh(retry: Boolean, done: (Boolean) -> Unit): Job {
        synchronized(lock) { refreshRunning = true }
        return scope.launch {
            var recovery = false
            var defer = false
            try {
                val hosts = store.hosts().mapNotNull(::profile)
                val discovered = synchronized(lock) {
                    hosts.groupBy { effective(it).group }.values.map { group ->
                        preferred(group).filter { profile ->
                            snapshots[profile.binding.profile]?.let {
                                it.binding == effective(profile) && it.capable && it.issue != OverviewIssue.Repair
                            } == true
                        }
                    }
                }
                for (routes in discovered) when (refreshRoutes(routes, foreground = false)) {
                    RefreshResult.Failed, RefreshResult.Unreachable -> recovery = true
                    RefreshResult.Busy -> defer = true
                    else -> Unit
                }
            } finally {
                try { publish() } finally { done(defer || recovery && !retry) }
            }
        }
    }

    fun finishRefresh(retry: Boolean, stopped: Boolean = false) = synchronized(lock) {
        refreshRunning = false
        val more = pendingRefresh
        pendingRefresh = false
        if (!stopped && (more || retry)) scheduleRefreshLocked(BACKGROUND_GAP_MS, !more, completed = true)
    }

    suspend fun refreshForeground() = withContext(Dispatchers.IO) {
        val hosts = store.hosts().mapNotNull(::profile)
        val candidates = synchronized(lock) { hosts.groupBy { effective(it).group }.values.map(::preferred) }
        publish()
        candidates.forEach { refreshRoutes(it, foreground = true) }
        publish()
    }

    private fun preferred(group: List<Profile>) = group.sortedWith(compareBy(
        { snapshots[it.binding.profile]?.takeIf { item -> item.binding == effective(it) }?.issue == OverviewIssue.Failed },
        { it.host.fingerprint == null },
    ))

    // Other authenticated paths to the same gateway are eligible only when a route could not be reached.
    private suspend fun refreshRoutes(routes: List<Profile>, foreground: Boolean): RefreshResult {
        var result = RefreshResult.Complete
        for (route in routes) {
            result = refresh(route, foreground)
            if (result != RefreshResult.Unreachable) break
        }
        return result
    }

    private enum class RefreshResult { Complete, Failed, Unreachable, Busy }
    private suspend fun refresh(profile: Profile, foreground: Boolean): RefreshResult {
        val binding: OverviewBinding
        val previous: OverviewStored?
        val start = SystemClock.elapsedRealtime()
        val now = System.currentTimeMillis()
        val job = currentCoroutineContext().job
        synchronized(lock) {
            binding = effective(profile)
            previous = snapshots[binding.profile]?.takeIf { it.binding == binding }
            if (previous?.issue == OverviewIssue.Repair) return RefreshResult.Complete
            if (!flights.add(binding.group)) return RefreshResult.Busy
            if (!foreground && start < (nextRead[binding.profile] ?: 0)) {
                flights.remove(binding.group)
                return RefreshResult.Busy
            }
            nextRead[binding.profile] = start + BACKGROUND_GAP_MS
        }
        return try {
            var unreachable = false
            val guard = ApprovalSendGuard {
                if (!job.isActive) throw java.io.IOException("Overview lookup cancelled")
                if (profile.host !in store.hosts() || profile(profile.host) != profile) throw credentialChanged()
            }
            val result = try {
                guard.check()
                Gateway(profile.host, SignedGatewayAuth(profile.host, store), expectedGatewayId = binding.gatewayId).use { gateway ->
                    if (previous?.capable == true && binding.gatewayId != null) {
                        gateway.readOverview(binding.gatewayId, guard)?.let { read ->
                            return@use OverviewStored(binding, true, OverviewSample.project(read.catalog, now, read.observedUs))
                        }
                        // Remember rollback even if the subsequent foreground compatibility read fails.
                        commit(profile, binding, previous.copy(capable = false, issue = OverviewIssue.Unsupported), now)
                    }
                    if (!foreground) return@use OverviewStored(binding, false, previous?.sample, OverviewIssue.Unsupported)
                    val catalog = gateway.list(null, allowUnavailable = true, guard = guard) { }
                    OverviewStored(binding.copy(gatewayId = gateway.gatewayId), gateway.supports(OVERVIEW_CAPABILITY),
                        OverviewSample.project(catalog, now, null))
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                val code = (error as? GatewayFailure)?.code ?: lanTransportFailure(error)?.code
                val issue = issue(code)
                unreachable = job.isActive && issue == OverviewIssue.Failed &&
                    (code in setOf("dns_failed", "tcp_failed", "lan_connection_failed") && error is GatewayFailure && error.httpStatus == null ||
                        error is java.net.UnknownHostException || error is java.net.ConnectException || error is java.net.NoRouteToHostException)
                val remembered = synchronized(lock) { snapshots[binding.profile]?.takeIf { it.binding == binding } }
                OverviewStored(binding, remembered?.capable == true,
                    remembered?.sample.takeUnless { issue == OverviewIssue.Repair }, issue)
            }
            if (job.isActive) commit(profile, binding, result, now)
            when {
                unreachable -> RefreshResult.Unreachable
                result.issue == OverviewIssue.Failed -> RefreshResult.Failed
                else -> RefreshResult.Complete
            }
        } finally {
            synchronized(lock) { flights.remove(binding.group) }
            publish()
        }
    }

    private fun commit(profile: Profile, binding: OverviewBinding, result: OverviewStored, startedAt: Long) = synchronized(lock) {
        if (profile.host !in store.hosts() || profile(profile.host) != profile) return@synchronized
        val latest = snapshots[binding.profile]?.takeIf { it.binding == binding }
        if ((latest?.sample?.checkedAtMs ?: 0) > startedAt) return@synchronized
        if (result.issue == OverviewIssue.Repair) hints.values.removeAll { it.binding == binding }
        val sample = if (result.issue == null) result.sample?.retainUnavailableFrom(latest?.sample) else result.sample
        snapshots[binding.profile] = result.copy(sample = sample)
        persist()
    }

    // Accept only the current app credential; pane summaries and previews are never written to disk.
    fun connected(host: HostIdentity, client: Gateway, catalog: PaneCatalog?, at: Long, periodic: Boolean = false, failureCode: String? = null) {
        scope.launch {
            val changed = synchronized(lock) {
                val profile = profile(host) ?: return@synchronized false
                val credential = runCatching { store.load(host) }.getOrNull() as? StoredCredential.App ?: return@synchronized false
                if (!client.usesCredential(credential) || profile.binding.registration != overviewRegistration(host, credential) ||
                    host !in store.hosts() || profile.binding.gatewayId != client.gatewayId) return@synchronized false
                val binding = effective(profile)
                val previous = snapshots[binding.profile]?.takeIf { it.binding == binding }
                if ((previous?.sample?.checkedAtMs ?: 0) > at) return@synchronized false
                if (catalog == null) {
                    val state = issue(failureCode)
                    if (previous?.issue == OverviewIssue.Repair || previous?.issue == state) return@synchronized false
                    if (state == OverviewIssue.Repair) hints.values.removeAll { it.binding == binding }
                    else if (previous?.sample == null) return@synchronized false
                    snapshots[binding.profile] = OverviewStored(binding, client.supports(OVERVIEW_CAPABILITY),
                        previous?.sample.takeUnless { state == OverviewIssue.Repair }, state)
                } else {
                    val sample = OverviewSample.project(catalog, at, null).retainUnavailableFrom(previous?.sample)
                    val result = OverviewStored(binding, client.supports(OVERVIEW_CAPABILITY), sample)
                    if (periodic && previous?.sample?.let { old ->
                            result.issue == previous.issue && at - old.checkedAtMs in 0 until UNCHANGED_SAMPLE_GAP_MS &&
                                sample.panes == old.panes && sample.knownMachines == old.knownMachines &&
                                sample.unknownMachines == old.unknownMachines && sample.retainedAtMs == old.retainedAtMs
                        } == true) return@synchronized false
                    snapshots[binding.profile] = result
                }
                persist()
                true
            }
            if (changed) publish()
        }
    }

    fun verifiedPush(host: HostIdentity, hostId: String, machine: String?, pane: String?, state: String?, changedUs: Long?) {
        val now = System.currentTimeMillis()
        val profile = profile(host)?.takeIf { it.hostId == hostId && host in store.hosts() } ?: return
        // FCM can release the process immediately after this callback. Schedule the system job before returning.
        synchronized(lock) {
            if (profile(host) != profile || host !in store.hosts()) return
            val binding = effective(profile)
            if (snapshots[binding.profile]?.takeIf { it.binding == binding }?.issue == OverviewIssue.Repair) return
            if (machine != null && pane != null && changedUs != null && state in setOf("working", "cancel", "done", "blocked") &&
                now - changedUs / 1000 in -30_000L until OVERVIEW_RETAIN_MS) {
                val event = WorkingHint(binding, machine, pane, changedUs, now, state == "working")
                val key = binding to event.key
                // Cancel silences exactly this pane's signal; it does not assert that the pane exited.
                if (changedUs > (hints[key]?.observedUs ?: 0L)) {
                    hints[key] = event
                    persist()
                }
            }
            scheduleRefreshLocked()
        }
        presentationChanged()
    }

    fun presentationChanged() { scope.launch { publish() } }

    fun isListLaunch(intent: Intent): Boolean = runCatching {
        intent.action == LIST && intent.getStringExtra(TARGET)?.takeIf { it.length in 1..8192 }?.let(disk::opensList) == true
    }.getOrDefault(false)

    fun resolve(intent: Intent): OverviewTarget? = runCatching {
        if (intent.action != ROW) return null
        val raw = intent.getStringExtra(TARGET)?.takeIf { it.length in 1..8192 } ?: return null
        disk.openTarget(raw)
    }.getOrNull()

    fun target(host: HostIdentity, client: Gateway, pane: io.github.zerodice0.beardr.connection.Pane): OverviewTarget? = synchronized(lock) {
        val profile = profile(host) ?: return@synchronized null
        val binding = effective(profile)
        val credential = store.load(host) as? StoredCredential.App ?: return@synchronized null
        if (!client.usesCredential(credential) || binding.gatewayId != client.gatewayId ||
            binding.registration != overviewRegistration(host, credential) || host !in store.hosts()) return@synchronized null
        OverviewTarget(binding, pane.host, pane.id, pane.terminal)
    }

    fun host(target: OverviewTarget): HostIdentity? = store.hosts().mapNotNull(::profile).singleOrNull {
        synchronized(lock) { effective(it) == target.binding && snapshots[it.binding.profile]?.issue != OverviewIssue.Repair }
    }?.host

    private fun persist() {
        if (runCatching { disk.write(snapshots.values, hints.values) }.isFailure) disk.discard()
    }

    // Compute directly from the authenticated on-disk book on first use. The RemoteViews factory
    // does not request a network job or render another widget from its Binder callback.
    fun widgetView(): OverviewView = projection(System.currentTimeMillis())

    private fun projection(now: Long): OverviewView {
        val consent = AndroidPush.get(context).overviewPushConsent()
        return synchronized(lock) {
            val profiles = store.hosts()
            val registrations = profiles.map(::profile)
            val inputs = profiles.zip(registrations).mapIndexed { i, (host, profile) ->
                val id = CredentialCipher.id(host)
                val binding = profile?.let(::effective) ?: OverviewBinding(id, "", null)
                val item = snapshots[id]?.takeIf { it.binding == binding }
                    ?: if (profile == null) OverviewStored(binding, false, issue = OverviewIssue.Repair) else null
                OverviewInput(binding, "게이트웨이 ${i + 1}", item)
            }
            val bindings = inputs.mapTo(mutableSetOf()) { it.binding }
            val withdrawn = snapshots.values.removeAll { it.binding !in bindings }
            // A dismissal can be newer than its server timestamp. Keep it until no retained row it
            // could silence can remain. Expired working signals never render even while stored.
            val expired = hints.values.removeAll { it.binding !in bindings ||
                now >= it.receivedAtMs + OVERVIEW_RETAIN_MS || it.binding.profile !in consent }
            if (withdrawn || expired) persist()
            overviewView(inputs, hints.values, now)
        }
    }

    private fun publish() = synchronized(rendering) {
        val now = System.currentTimeMillis()
        val view = projection(now)
        state.value = view
        scheduleExpiry(view.counts.nextPresentationAtMs, now)
        runCatching { OverviewWidget.render(context, view) }
    }

    private fun scheduleExpiry(at: Long?, now: Long) {
        if (expiry == at) return
        expiry = at
        scheduler.cancel(EXPIRY_JOB)
        if (at != null) scheduler.schedule(JobInfo.Builder(EXPIRY_JOB, ComponentName(context, OverviewJob::class.java))
            .setMinimumLatency((at - now).coerceAtLeast(1)).build())
    }

    fun expire(done: () -> Unit): Job = scope.launch { try { publish() } finally { done() } }

    companion object {
        const val LIST = "io.github.zerodice0.beardr.OVERVIEW_LIST"
        const val ROW = "io.github.zerodice0.beardr.OVERVIEW_ROW"
        private const val TARGET = "overview_target"
        fun owns(intent: Intent) = intent.action == LIST || intent.action == ROW
        fun listIntent(context: Context): Intent? = runCatching {
            launch(context, LIST).putExtra(TARGET, get(context).listToken)
        }.getOrNull()
        fun rowTemplateIntent(context: Context): Intent = launch(context, ROW)
        fun rowIntent(context: Context, target: OverviewTarget): Intent? = runCatching {
            rowTemplateIntent(context).putExtra(TARGET, get(context).disk.sealTarget(target))
        }.getOrNull()
        private fun launch(context: Context, action: String) = Intent(context, MainActivity::class.java).setAction(action)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        @SuppressLint("StaticFieldLeak") // Application context only.
        private var instance: AgentOverview? = null
        @Synchronized fun get(context: Context): AgentOverview =
            instance ?: AgentOverview(context.applicationContext).also { instance = it }
    }
}

private fun credentialChanged() = GatewayFailure("app_repair_required", "저장한 기기 등록이 바뀌었습니다.")
private fun issue(code: String?) = if (code in setOf("unauthenticated", "app_repair_required", "device_key_unavailable",
        "credential_store_failed", "gateway_identity_changed", "tls_pin_mismatch", "invalid_origin", "app_auth_unsupported"))
    OverviewIssue.Repair else OverviewIssue.Failed

internal fun overviewRegistration(host: HostIdentity, credential: StoredCredential.App): String = MessageDigest.getInstance("SHA-256")
    .digest(listOf(host.origin, host.fingerprint.orEmpty(), credential.hostId, credential.deviceId, credential.keyId, credential.token)
        .joinToString("\u0000").encodeToByteArray()).toHex()

class OverviewJob : JobService() {
    private val running = mutableMapOf<Int, Pair<JobParameters, Job>>()
    override fun onStartJob(params: JobParameters): Boolean {
        val overview = AgentOverview.get(this)
        fun done(retry: Boolean) {
            Handler(mainLooper).post {
                if (running[params.jobId]?.first !== params) return@post
                running.remove(params.jobId)
                jobFinished(params, false)
                if (params.jobId == REFRESH_JOB) overview.finishRefresh(retry)
            }
        }
        val job = if (params.jobId == EXPIRY_JOB) overview.expire { done(false) }
            else overview.runRefresh(params.extras.getBoolean("retry"), ::done)
        running[params.jobId] = params to job
        return true
    }
    override fun onStopJob(params: JobParameters): Boolean {
        running.remove(params.jobId)?.second?.cancel()
        if (params.jobId == REFRESH_JOB) AgentOverview.get(this).finishRefresh(retry = false, stopped = true)
        return params.jobId == REFRESH_JOB
    }
}

class OverviewPolicyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val pending = goAsync()
        AgentOverview.get(context).expire { pending.finish() }
    }
}
