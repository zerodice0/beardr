package io.github.zerodice0.beardr.overview

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.view.View
import android.widget.RemoteViews
import android.widget.RemoteViewsService
import io.github.zerodice0.beardr.R

class OverviewWidget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, appWidgetIds: IntArray) {
        if (appWidgetIds.isNotEmpty()) AgentOverview.get(context).requestRefresh()
    }

    companion object {
        private const val HEADER_REQUEST = 0x0be0
        private const val ROW_TEMPLATE_REQUEST = 0x0be1

        // Use the lazy collection across API levels: all pane rows need not fit in one Binder parcel.
        @Suppress("DEPRECATION")
        internal fun render(context: Context, view: OverviewView) {
            val manager = AppWidgetManager.getInstance(context)
            val ids = manager.getAppWidgetIds(ComponentName(context, OverviewWidget::class.java))
            if (ids.isEmpty()) return
            val headerTap = AgentOverview.listIntent(context)?.let {
                PendingIntent.getActivity(context, HEADER_REQUEST, it,
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            }
            // Only the sealed extras are filled in. The template fixes the activity and action.
            val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
            val rowTap = PendingIntent.getActivity(context, ROW_TEMPLATE_REQUEST, AgentOverview.rowTemplateIntent(context), mutable)
            val counts = view.counts
            val expired = overviewWidgetExpired(counts, System.currentTimeMillis())
            val checked = counts.checkedAtMs?.let { overviewTime(context, it) }
            for (id in ids) {
                val adapter = Intent(context, OverviewWidgetService::class.java)
                    .setData(Uri.parse("beardr-overview-widget:$id"))
                val widget = RemoteViews(context.packageName, R.layout.overview_widget).apply {
                    setOnClickPendingIntent(R.id.overview_widget_header, headerTap)
                    setRemoteAdapter(R.id.overview_widget_list, adapter)
                    setPendingIntentTemplate(R.id.overview_widget_list, rowTap)
                    setEmptyView(R.id.overview_widget_list, R.id.overview_widget_empty)
                    setTextViewText(R.id.overview_widget_counts, if (expired) context.getString(R.string.overview_counts_unchecked)
                        else overviewCountText(context, overviewDisplayedWorking(counts), counts.blocked))
                    val details = buildList {
                        if (counts.unknown > 0) add(context.getString(R.string.overview_count_unknown, counts.unknown))
                        if (counts.pendingWorking) add(context.getString(R.string.overview_pending_working))
                    }.joinToString(" · ")
                    setTextViewText(R.id.overview_widget_detail, details)
                    setViewVisibility(R.id.overview_widget_detail, if (details.isEmpty()) View.GONE else View.VISIBLE)
                    setTextViewText(R.id.overview_widget_checked_at, checked?.let { context.getString(R.string.overview_checked_at, it) })
                    setViewVisibility(R.id.overview_widget_checked_at, if (checked == null) View.GONE else View.VISIBLE)
                    setTextViewText(R.id.overview_widget_empty, context.getString(
                        if (expired || counts.unknown > 0 || counts.working == null) R.string.overview_widget_waiting
                        else R.string.overview_widget_empty,
                    ))
                }
                manager.updateAppWidget(id, widget)
            }
            manager.notifyAppWidgetViewDataChanged(ids, R.id.overview_widget_list)
        }
    }
}

class OverviewWidgetService : RemoteViewsService() {
    override fun onGetViewFactory(intent: Intent): RemoteViewsFactory = OverviewWidgetRows(applicationContext)
}

private class OverviewWidgetRows(private val context: Context) : RemoteViewsService.RemoteViewsFactory {
    @Volatile private var rows: List<OverviewRow> = emptyList()

    override fun onCreate() = Unit
    override fun onDestroy() { rows = emptyList() }
    override fun onDataSetChanged() {
        val view = AgentOverview.get(context).widgetView()
        rows = view.rows.sortedBy {
            when (it.pane.agentStatus) {
                "blocked" -> 0
                "working" -> 1
                "done" -> 2
                "idle" -> 3
                else -> 4
            }
        }
    }

    override fun getCount() = rows.size
    override fun getItemId(position: Int) = position.toLong()
    override fun hasStableIds() = false
    override fun getViewTypeCount() = 2
    override fun getLoadingView(): RemoteViews? = null

    override fun getViewAt(position: Int): RemoteViews? {
        val row = rows.getOrNull(position) ?: return null
        if (System.currentTimeMillis() - row.checkedAtMs !in 0 until OVERVIEW_RETAIN_MS) return null
        val pane = row.pane
        val target = if (pane.selectable) AgentOverview.rowIntent(context, row.target)?.extras?.takeUnless { it.isEmpty } else null
        val machine = pane.machine.takeUnless { it == pane.host }?.let(::overviewWidgetLabel)
        val name = overviewWidgetLabel(pane.label) ?: when (pane.agent.lowercase()) {
            "pi" -> "pi"
            "claude" -> "Claude Code"
            "codex" -> "Codex"
            else -> context.getString(R.string.overview_widget_agent)
        }
        val status = if (!pane.selectable) R.string.overview_widget_unavailable else when (pane.agentStatus) {
            "blocked" -> R.string.overview_widget_blocked
            "working" -> R.string.overview_widget_working
            "done" -> R.string.overview_widget_done
            "idle" -> R.string.overview_widget_idle
            else -> R.string.overview_widget_unknown
        }
        // Use a distinct view type so a recycled row cannot retain a previous row's target.
        val layout = if (target == null) R.layout.overview_widget_row_inactive else R.layout.overview_widget_row
        return RemoteViews(context.packageName, layout).apply {
            setTextViewText(R.id.overview_widget_row_name, name)
            setTextViewText(R.id.overview_widget_row_machine, machine)
            setViewVisibility(R.id.overview_widget_row_machine, if (machine == null) View.GONE else View.VISIBLE)
            val text = context.getString(status)
            val fresh = row.current && System.currentTimeMillis() - row.checkedAtMs < OVERVIEW_VALID_MS
            setTextViewText(R.id.overview_widget_row_status, if (fresh) text else context.getString(
                R.string.overview_widget_last_status, text, overviewTime(context, row.checkedAtMs),
            ))
            setTextColor(R.id.overview_widget_row_status, context.getColor(
                if (status == R.string.overview_widget_blocked) R.color.overview_widget_attention else R.color.overview_widget_muted,
            ))
            target?.let { setOnClickFillInIntent(R.id.overview_widget_row, Intent().putExtras(it)) }
        }
    }
}

internal fun overviewWidgetExpired(counts: OverviewCounts, nowMs: Long): Boolean =
    counts.validUntilMs?.let { it <= nowMs } ?: false

private val widgetNonDisplayChars = Regex("[\\p{C}\\s]+")
private val widgetAddressLike = Regex("[/\\\\@:=]|\\b[\\p{L}\\p{N}][\\p{L}\\p{N}-]*\\.[\\p{L}\\p{N}][\\p{L}\\p{N}.-]*\\b")

// A label may itself be an address or path. Never fall back to raw gateway, pane or machine IDs.
internal fun overviewWidgetLabel(label: String): String? {
    val title = label.replace(widgetNonDisplayChars, " ").trim()
    return title.takeIf { it.isNotEmpty() && !widgetAddressLike.containsMatchIn(it) }?.take(64)
}
