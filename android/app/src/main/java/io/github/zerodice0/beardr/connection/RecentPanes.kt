package io.github.zerodice0.beardr.connection

internal const val RECENT_PANE_TTL_MS = 24 * 60 * 60 * 1000L
internal const val RECENT_PANE_CLOCK_SKEW_MS = 5 * 60 * 1000L
private const val RECENT_PANE_LIMIT = 8

internal data class RecentPaneId(val host: String, val terminal: String)
internal val Pane.recentId get() = RecentPaneId(host, terminal)

internal data class RecentPanes(val entries: List<Entry> = emptyList()) {
    internal data class Entry(val pane: RecentPaneId, val viewedAt: Long)

    val nextExpiryAt: Long? get() = entries.minOfOrNull { it.viewedAt + RECENT_PANE_TTL_MS }

    fun pruned(now: Long) = RecentPanes(entries.mapNotNull { entry ->
        when {
            entry.viewedAt <= now - RECENT_PANE_TTL_MS -> null
            entry.viewedAt <= now -> entry
            entry.viewedAt - now <= RECENT_PANE_CLOCK_SKEW_MS -> entry.copy(viewedAt = now)
            else -> null
        }
    })

    fun viewed(pane: RecentPaneId, now: Long): RecentPanes {
        // Retain the current view as well, so it can enter the list on the next switch.
        return fromEntries(listOf(Entry(pane, now)) + pruned(now).entries)
    }

    fun without(panes: Set<RecentPaneId>) = RecentPanes(entries.filterNot { it.pane in panes })

    fun visible(current: Pane?, catalog: List<Pane>): List<Pane> {
        val selectable = catalog.filter { it.selectable }.associateBy { it.recentId }
        val currentId = current?.recentId
        return entries.asSequence().filter { it.pane != currentId }
            .mapNotNull { selectable[it.pane] }.take(RECENT_PANE_LIMIT).toList()
    }

    companion object {
        fun fromEntries(entries: List<Entry>) = RecentPanes(entries.distinctBy { it.pane }.take(RECENT_PANE_LIMIT + 1))
    }
}
