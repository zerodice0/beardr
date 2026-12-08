package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.Pane

internal data class SidebarWorkspace(val id: String, val label: String, val panes: List<Pane>,
    val repoKey: String, val linked: Boolean, val indented: Boolean = false)

/** Orders worktrees like herdr: each repository occupies the position of its first member. */
internal fun sidebarWorkspaces(machine: List<Pane>): List<SidebarWorkspace> {
    val groups = machine.groupBy { it.group.second }.mapValuesTo(linkedMapOf()) { (id, panes) ->
        val first = panes.first()
        SidebarWorkspace(id, first.place, panes, first.repoKey, first.linkedWorktree)
    }
    for (child in machine.filter { it.linkedWorktree }) for (parent in child.emptyParents) {
        groups.putIfAbsent(parent.id, SidebarWorkspace(parent.id, display(parent.label).ifEmpty { parent.id },
            emptyList(), child.repoKey, linked = false))
    }
    val repositories = groups.values.filter { it.repoKey.isNotBlank() }.groupBy { it.repoKey }
    val emitted = mutableSetOf<String>()
    return groups.values.flatMap { row ->
        val repo = repositories[row.repoKey]
        if (repo == null || repo.none { it.linked } || repo.all { it.linked }) listOf(row)
        else if (!emitted.add(row.repoKey)) emptyList()
        else repo.filterNot { it.linked } + repo.filter { it.linked }.map { it.copy(indented = true) }
    }
}
