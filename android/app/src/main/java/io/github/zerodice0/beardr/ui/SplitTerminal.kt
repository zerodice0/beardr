package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.Pane

internal class SplitControls(
    val screens: List<Pair<WorkbenchTerminal, Pane?>>,
    val open: (Pane) -> Unit,
    val activate: (WorkbenchTerminal) -> Unit,
    val collapse: () -> Unit,
) {
    val divided get() = screens.size == 2
}

@Composable
internal fun TerminalRow(active: WorkbenchTerminal, current: Pane, split: SplitControls?,
    content: @Composable (WorkbenchTerminal, Pane, Boolean) -> Unit) {
    Row(Modifier.fillMaxSize()) {
        val screens = split?.screens ?: listOf(active to current)
        screens.forEach { (screen, pane) ->
            if (pane == null) return@forEach
            key(screen) {
                val selected = screen === active
                Column(Modifier.weight(1f).fillMaxHeight()) {
                    if (split?.divided == true) {
                        val color = if (selected) Ink.mint else Ink.dim
                        Tap(Modifier.fillMaxWidth().background(Ink.bezel), label = "${pane.name} 선택",
                            takeFocus = false, onClick = { split.activate(screen) }) {
                            Copy(pane.name, Modifier.padding(horizontal = 12.dp), size = 13, color = color, lines = 1)
                        }
                        Box(Modifier.fillMaxWidth().height(2.dp).background(if (selected) color else Ink.seam))
                    }
                    Box(Modifier.weight(1f)) {
                        content(screen, if (selected) current else pane, selected)
                        if (!selected && split != null) {
                            // The first tap selects this terminal, never a link or a mouse target in it.
                            Tap(Modifier.fillMaxSize(), label = "${pane.name} 선택", takeFocus = false,
                                onClick = { split.activate(screen) }) {}
                        }
                    }
                }
            }
        }
    }
}
