package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog

internal fun viewedPane(pane: Pane?, resumed: Boolean, terminalRoute: Boolean, settingsOpen: Boolean,
    displayed: Boolean, connected: Boolean): Pane? =
    if (resumed && terminalRoute && !settingsOpen && displayed && connected) pane else null

internal fun PaneCatalog.notificationPane(pane: Pane): Pane =
    // Terminal IDs can coincide across machines. Keep the same host if it still has this terminal.
    find(pane) ?: panes.singleOrNull { it.terminal == pane.terminal } ?: pane
