package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.RECENT_PANE_TTL_MS
import io.github.zerodice0.beardr.connection.RecentPaneId
import io.github.zerodice0.beardr.connection.RecentPanes
import org.json.JSONArray
import org.json.JSONObject

internal fun RecentPanes.encode(): String? {
    val latest = entries.firstOrNull() ?: return null
    val recent = JSONArray().apply { entries.drop(1).forEach { put(it.encode()) } }
    return JSONObject().put("latest", latest.encode()).put("recent", recent).toString()
}

private fun RecentPanes.Entry.encode() = JSONObject().put("host", pane.host).put("terminal", pane.terminal)
    .put("viewedAt", viewedAt)

internal fun decodeRecentPanes(raw: String?): RecentPanes {
    if (raw == null) return RecentPanes()
    val json = runCatching { JSONObject(raw) }.getOrNull() ?: return RecentPanes()
    val entries = buildList {
        json.optJSONObject("latest")?.entry()?.let { add(it) }
        val recent = json.optJSONArray("recent") ?: return@buildList
        for (index in 0 until recent.length()) recent.optJSONObject(index)?.entry()?.let { add(it) }
    }
    return RecentPanes.fromEntries(entries)
}

private fun JSONObject.entry(): RecentPanes.Entry? {
    val host = opt("host") as? String ?: return null
    val terminal = opt("terminal") as? String ?: return null
    val viewedAt = optLong("viewedAt", 0)
    if (host.isBlank() || terminal.isBlank() || viewedAt !in 1..Long.MAX_VALUE - RECENT_PANE_TTL_MS) return null
    return RecentPanes.Entry(RecentPaneId(host, terminal), viewedAt)
}
