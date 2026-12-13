package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.Pane
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AttentionReturnTest {
    private fun pane(host: String, id: String, status: String = "blocked", seq: Long = 0, agent: String = "pi",
        selectable: Boolean = true) =
        Pane(host = host, terminal = "t-$id", label = id, id = id, selectable = selectable, agent = agent,
            agentStatus = status, stateChange = seq)

    private fun ids(panes: List<Pane?>) = panes.map { it?.id }

    @Test fun blockedAgentsKeepLocalFirstThenOldestStateChangePerMachine() {
        val panes = listOf(pane("alpha", "a2", seq = 5), pane("local", "l2", seq = 900), pane("alpha", "a1", seq = 1),
            pane("local", "l1", seq = 3), pane("local", "done", "done"), pane("local", "terminal", agent = ""),
            pane("local", "hidden", selectable = false))
        assertEquals(listOf("l1", "l2", "a1", "a2"), ids(blockedAgents(panes)))
    }

    @Test fun nextBlockedAgentCyclesAndIsAbsentWhenOnlyTheCurrentOneWaits() {
        val l1 = pane("local", "l1", seq = 1)
        val l2 = pane("local", "l2", seq = 2)
        val a1 = pane("alpha", "a1", seq = 1)
        val work = pane("local", "work", "working")
        val all = listOf(a1, l2, work, l1)
        assertEquals("l1", nextBlockedAgent(all, work)?.id)
        assertEquals("l2", nextBlockedAgent(all, l1)?.id)
        assertEquals("l1", nextBlockedAgent(all, a1)?.id)
        assertEquals("l1", nextBlockedAgent(all, null)?.id)
        assertNull(nextBlockedAgent(listOf(l1, work), l1))
        assertEquals("l1", nextBlockedAgent(listOf(l1, work), work)?.id)
        assertNull(nextBlockedAgent(listOf(work), work))
    }

    @Test fun panesWithTheSameNumberOnAnotherHostAreDifferentTargets() {
        val local = pane("local", "1")
        val remote = pane("alpha", "1").copy(terminal = local.terminal)
        assertNotEquals(local.identity, remote.identity)
        assertEquals("alpha", nextBlockedAgent(listOf(local, remote), local)?.host)
    }

    @Test fun chainedJumpsKeepTheFirstOriginAndOtherPanesStartANewOne() {
        val origin = pane("local", "origin", "working")
        val first = pane("local", "first")
        val second = pane("alpha", "second")
        val other = pane("local", "other", "idle")
        val one = startAttentionJump(null, origin, first)
        assertEquals(AttentionJump(origin.identity, first.identity), one)
        val two = startAttentionJump(one, first, second)
        assertEquals(AttentionJump(origin.identity, second.identity), two)
        assertEquals(AttentionJump(other.identity, first.identity), startAttentionJump(two, other, first))
        assertNull(startAttentionJump(null, null, first))
    }

    @Test fun returnOnlyWhileOnTheJumpTargetAndWhileTheOriginIsStillSelectable() {
        val origin = pane("local", "origin", "working")
        val target = pane("alpha", "target")
        val jump = AttentionJump(origin.identity, target.identity)
        val panes = listOf(origin, target)
        assertEquals("origin", returnTarget(jump, target, panes)?.id)
        assertNull(returnTarget(jump, origin, panes))
        assertNull(returnTarget(jump, target, listOf(target)))
        assertNull(returnTarget(jump, target, listOf(origin.copy(selectable = false), target)))
        assertNull(returnTarget(null, target, panes))
    }
}
