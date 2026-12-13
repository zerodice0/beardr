package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.Pane

/** A jump to a waiting agent: where it started and which pane it reached. Panes are never compared across hosts by number. */
internal data class AttentionJump(val origin: Pair<String, String>, val target: Pair<String, String>)

/**
 * Agents waiting for an answer, local machine first, then in the order the machines are listed.
 * Within one machine the longest-waiting agent comes first; state counters are only comparable per machine.
 */
internal fun blockedAgents(panes: List<Pane>): List<Pane> {
    val blocked = panes.filter { it.selectable && it.agent.isNotBlank() && it.agentStatus == "blocked" }
    val hosts = blocked.map { it.host }.distinct().sortedBy { if (it == "local") 0 else 1 }
    return hosts.flatMap { host -> blocked.filter { it.host == host }.sortedBy(Pane::stateChange) }
}

/** The blocked agent after [current], wrapping around. Null when no other agent is waiting. */
internal fun nextBlockedAgent(panes: List<Pane>, current: Pane?): Pane? {
    val blocked = blockedAgents(panes)
    val index = blocked.indexOfFirst { it.identity == current?.identity }
    if (index < 0) return blocked.firstOrNull()
    return if (blocked.size > 1) blocked[(index + 1) % blocked.size] else null
}

/** Chained jumps keep the first origin; a jump from any other pane starts a new one. */
internal fun startAttentionJump(jump: AttentionJump?, current: Pane?, target: Pane): AttentionJump? {
    current ?: return null
    val origin = if (jump?.target == current.identity) jump.origin else current.identity
    return AttentionJump(origin, target.identity)
}

/** The pane to return to, only while the user is still on the pane the jump reached. */
internal fun returnTarget(jump: AttentionJump?, current: Pane?, panes: List<Pane>): Pane? {
    if (jump == null || current == null || jump.target != current.identity) return null
    return panes.firstOrNull { it.selectable && it.identity == jump.origin }
}
