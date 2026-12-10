package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog

internal fun viewedPane(pane: Pane?, resumed: Boolean, terminalRoute: Boolean, settingsOpen: Boolean,
    displayed: Boolean, connected: Boolean): Pane? =
    if (resumed && terminalRoute && !settingsOpen && displayed && connected) pane else null

// Terminal IDs are scoped to their machine, even when only one other machine has a matching ID.
internal fun PaneCatalog.notificationPane(pane: Pane): Pane = find(pane) ?: pane
