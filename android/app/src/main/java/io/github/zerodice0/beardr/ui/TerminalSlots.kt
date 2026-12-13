package io.github.zerodice0.beardr.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog

internal fun canSplit(smallestWidthDp: Int, widthDp: Int) = smallestWidthDp >= 600 && widthDp >= 600

/** Keep both surfaces in place when the input target changes. */
internal class TerminalSlots<T : Any>(first: T) {
    class Slot<T>(val terminal: T, initial: Pane?) {
        var pane by mutableStateOf(initial)
    }

    private var left by mutableStateOf(Slot(first, null))
    private var right by mutableStateOf<Slot<T>?>(null)
    var active by mutableStateOf(left)
        private set
    val other get() = if (active === left) right else left
    val visible get() = listOfNotNull(left, right)

    fun split(pane: Pane, create: () -> T): Boolean {
        val current = active.pane ?: return false
        if (right != null || !pane.selectable || current.identity == pane.identity) return false
        right = Slot(create(), pane)
        return true
    }

    fun activate(terminal: T): Boolean {
        val next = other?.takeIf { it.terminal === terminal } ?: return false
        active = next
        return true
    }

    fun collapse(): T? {
        val removed = other ?: return null
        left = active
        right = null
        return removed.terminal
    }

    fun refresh(catalog: PaneCatalog) {
        visible.forEach { it.pane = catalog.updateSelection(it.pane) }
    }
}
