package io.github.zerodice0.beardr.push

import java.security.MessageDigest

private const val SUMMARY_TAG = "beardr-summary"

internal fun notificationTag(localId: String, messageTag: String): String =
    "$localId:${pushB64(MessageDigest.getInstance("SHA-256").digest(messageTag.encodeToByteArray()))}"

internal data class PaneNotificationTags(val pane: String, val summary: String) {
    fun suppresses(tag: String): Boolean = pane == tag
}

internal fun paneNotificationTags(localId: String, machine: String, pane: String) =
    PaneNotificationTags(notificationTag(localId, "$machine/$pane"), notificationTag(localId, SUMMARY_TAG))
