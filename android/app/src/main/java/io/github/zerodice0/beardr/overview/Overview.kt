package io.github.zerodice0.beardr.overview

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog

internal const val OVERVIEW_CAPABILITY = "app-overview"
internal const val OVERVIEW_VALID_MS = 5 * 60 * 1000L
internal const val OVERVIEW_RETAIN_MS = 60 * 60 * 1000L

internal data class OverviewBinding(val profile: String, val registration: String, val gatewayId: String?) {
    val group get() = gatewayId ?: profile
}

internal data class OverviewTarget(val binding: OverviewBinding, val machine: String, val pane: String, val terminal: String) {
    fun find(catalog: PaneCatalog): Pane? = catalog.visiblePanes.singleOrNull {
        it.selectable && it.host == machine && it.id == pane && it.terminal == terminal
    }
}

internal data class OverviewRow(val pane: Pane, val target: OverviewTarget, val gatewayLabel: String,
    val checkedAtMs: Long, val current: Boolean)
internal data class OverviewCounts(val working: Int?, val blocked: Int?, val unknown: Int,
    val pendingWorking: Boolean, val checkedAtMs: Long?, val validUntilMs: Long?,
    val nextPresentationAtMs: Long? = validUntilMs)
internal data class OverviewSource(val id: String, val gatewayLabel: String, val checkedAtMs: Long?, val unavailable: Int,
    val issue: OverviewIssue?)
internal enum class OverviewIssue { Unchecked, Unsupported, Failed, Repair, Stale }
internal data class OverviewView(val rows: List<OverviewRow> = emptyList(), val sources: List<OverviewSource> = emptyList(),
    val counts: OverviewCounts = OverviewCounts(null, null, 0, false, null, null))

internal data class OverviewSample(val panes: List<Pane>, val unknownMachines: Int, val checkedAtMs: Long,
    val observedUs: Long? = null, val remoteUs: Map<String, Long> = emptyMap(),
    val validUntilMs: Long = checkedAtMs + OVERVIEW_VALID_MS, val knownMachines: Set<String> = setOf("local"), val unavailableMachines: Set<String> = emptySet(),
    val retainedAtMs: Map<String, Long> = emptyMap()) {
    fun current(now: Long) = now in checkedAtMs until validUntilMs
    fun includes(hint: WorkingHint): Boolean {
        if (hint.machine !in knownMachines) return false
        return when {
            hint.machine != "local" -> remoteUs[hint.machine]?.let { it >= hint.observedUs } == true
            observedUs != null -> observedUs >= hint.observedUs
            else -> checkedAtMs > hint.receivedAtMs
        }
    }

    fun checkedFor(machine: String): Long {
        retainedAtMs[machine]?.let { return it }
        val remote = remoteUs[machine] ?: return checkedAtMs
        val age = ((observedUs ?: checkedAtMs * 1000) - remote).coerceAtLeast(0) / 1000
        return checkedAtMs - age
    }

    fun retainUnavailableFrom(previous: OverviewSample?): OverviewSample {
        val old = previous ?: return this
        val retained = old.panes.filter { it.host in unavailableMachines && checkedAtMs - old.checkedFor(it.host) in 0 until OVERVIEW_RETAIN_MS }
        return copy(panes = panes + retained, retainedAtMs = retained.associate { it.host to old.checkedFor(it.host) })
    }

    companion object {
        fun project(catalog: PaneCatalog, at: Long, observedUs: Long?): OverviewSample {
            val remoteUs = mutableMapOf<String, Long>()
            var deadline = at + OVERVIEW_VALID_MS
            val hosts = catalog.hosts.orEmpty().filter { host ->
                if (!host.selectable) return@filter false
                if (host.id != "local") {
                    val serverUs = observedUs ?: at * 1000
                    val timeUs = host.updatedAtSeconds?.takeIf { it <= serverUs / 1_000_000 + 1 }
                        ?.times(1_000_000) ?: return@filter false
                    val ageMs = (serverUs - timeUs).coerceAtLeast(0) / 1000
                    if (ageMs >= OVERVIEW_VALID_MS) return@filter false
                    remoteUs[host.id] = timeUs
                    deadline = minOf(deadline, at + OVERVIEW_VALID_MS - ageMs)
                }
                true
            }.mapTo(mutableSetOf()) { it.id }
            val unknown = catalog.hosts?.let { it.size - hosts.size + if (it.none { host -> host.id == "local" }) 1 else 0 } ?: 1
            val panes = catalog.visiblePanes.filter { it.agent.isNotBlank() && it.selectable && it.host in hosts }.map {
                // No output, summaries, shell paths, complete terminal titles, or connection addresses.
                Pane(it.host, it.terminal, it.label.take(160), it.id, machine = it.machine.take(80),
                    workspace = it.workspace.take(80), agent = it.agent.take(32),
                    agentStatus = it.agentStatus.take(32), project = it.project.take(80), stateChange = it.stateChange)
            }
            return OverviewSample(panes, unknown, at, observedUs, remoteUs, deadline, hosts, catalog.hosts.orEmpty().map { it.id }.toSet() - hosts)
        }
    }
}

internal data class OverviewStored(val binding: OverviewBinding, val capable: Boolean, val sample: OverviewSample? = null,
    val issue: OverviewIssue? = null)
internal data class WorkingHint(val binding: OverviewBinding, val machine: String, val pane: String,
    val observedUs: Long, val receivedAtMs: Long, val working: Boolean = true) {
    val checkedAtMs get() = minOf(receivedAtMs, observedUs / 1000)
    val expiresAtMs get() = checkedAtMs + OVERVIEW_RETAIN_MS
    val key get() = Triple(binding.group, machine, pane)
}

internal data class OverviewInput(val binding: OverviewBinding, val label: String, val stored: OverviewStored?)

internal fun overviewView(inputs: List<OverviewInput>, hints: Collection<WorkingHint>, now: Long): OverviewView {
    val rows = mutableListOf<OverviewRow>()
    val sources = mutableListOf<OverviewSource>()
    val freshUntil = mutableListOf<Long>()
    val transitions = mutableListOf<Long>()
    val checked = mutableListOf<Long>()
    val pendingUntil = mutableListOf<Long>()
    var hasConfirmed = false
    var unknown = 0
    inputs.groupBy { it.binding.group }.forEach { (group, entries) ->
        // One catalog per authenticated gateway. A revoked route contributes neither rows nor events.
        val eligible = entries.filter { it.stored?.issue != OverviewIssue.Repair }
        val latest = eligible.filter { it.stored?.sample?.checkedAtMs?.let { at -> at <= now } == true }
            .maxByOrNull { it.stored?.sample?.checkedAtMs ?: 0 }
        val winner = eligible.filter { it.stored?.issue == null && it.stored?.sample?.current(now) == true }
            .maxByOrNull { it.stored?.sample?.checkedAtMs ?: 0 }
        val route = winner ?: latest
        val label = (route ?: entries.first()).label
        val sample = route?.stored?.sample
        val last = sample?.checkedAtMs
        if (last != null) checked += last
        val events = hints.filter { hint -> eligible.any { it.binding == hint.binding } && now >= hint.receivedAtMs }
            .groupBy { it.machine to it.pane }.mapValues { (_, events) -> events.maxBy { it.observedUs } }
        val unchecked = if (winner == null || sample == null) emptySet() else events.values.filter {
            it.machine in sample.knownMachines && !sample.includes(it) && now < it.receivedAtMs + OVERVIEW_RETAIN_MS
        }.mapTo(mutableSetOf()) { it.machine }
        val known = if (winner != null && sample != null) sample.knownMachines - unchecked else emptySet()
        val missing = if (winner != null && sample != null) sample.unknownMachines + unchecked.size else 1
        unknown += missing
        hasConfirmed = hasConfirmed || known.isNotEmpty()
        if (winner != null && sample != null) freshUntil += sample.validUntilMs
        val issue = if (winner != null) OverviewIssue.Stale.takeIf { unchecked.isNotEmpty() }
            else entries.firstNotNullOfOrNull { it.stored?.issue } ?: if (last != null) OverviewIssue.Stale else OverviewIssue.Unchecked
        sources += OverviewSource(group, label, last, missing, issue)
        if (sample != null) sample.panes.forEach { pane ->
            val at = sample.checkedFor(pane.host)
            val target = OverviewTarget(route.binding, pane.host, pane.id, pane.terminal)
            val retainedUntil = at + OVERVIEW_RETAIN_MS
            val current = pane.host in known
            if (now in at until retainedUntil) {
                rows += OverviewRow(pane, target, label, at, current)
                transitions += retainedUntil
            }
            val event = events[pane.host to pane.id]
            if (!current && pane.agentStatus == "working" && now in at until retainedUntil &&
                (event == null || sample.includes(event))) pendingUntil += retainedUntil
        }
        events.values.filter { event -> event.working && now < event.expiresAtMs && sample?.includes(event) != true }
            .forEach { event -> pendingUntil += event.expiresAtMs }
    }
    val confirmed = rows.filter { it.current }
    val next = (freshUntil + transitions + pendingUntil).minOrNull()
    return OverviewView(rows, sources, OverviewCounts(confirmed.count { it.pane.agentStatus == "working" }.takeIf { hasConfirmed },
        confirmed.count { it.pane.agentStatus == "blocked" }.takeIf { hasConfirmed }, unknown, pendingUntil.isNotEmpty(),
        checked.maxOrNull(), freshUntil.minOrNull(), next))
}

// Current route details stay in memory. Replace its entire saved gateway group, not rows matched by machine ID.
internal fun overviewLiveRows(view: OverviewView, group: String?): List<OverviewRow> =
    if (group == null) view.rows else view.rows.filterNot { it.target.binding.group == group }
