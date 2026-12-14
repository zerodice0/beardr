package io.github.zerodice0.beardr.overview

import android.content.Context
import android.text.format.DateUtils
import io.github.zerodice0.beardr.R

// An unconfirmed working signal must not be displayed as a confirmed zero.
internal fun overviewDisplayedWorking(counts: OverviewCounts): Int? =
    counts.working?.takeUnless { it == 0 && counts.pendingWorking }

internal fun overviewTime(context: Context, at: Long): String = DateUtils.formatDateTime(context, at,
    DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME or DateUtils.FORMAT_ABBREV_MONTH)

internal fun overviewCountText(context: Context, working: Int?, blocked: Int?): String {
    val unchecked = context.getString(R.string.overview_count_unchecked)
    return context.getString(R.string.overview_counts, working?.toString() ?: unchecked, blocked?.toString() ?: unchecked)
}
