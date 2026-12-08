package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.EmptyWorkspace
import io.github.zerodice0.beardr.connection.Pane
import org.junit.Assert.*
import org.junit.Test

class PaneCloseTest {
    private val pi = Pane("local", "t1", "검토", "w1:p1", workspace = "beardr", workspaceId = "w1",
        tab = "개발", tabId = "w1:t1", agent = "pi")
    private val shell = pi.copy(terminal = "t2", id = "w1:p2", label = "/tmp - zsh", agent = "")
    private val remote = shell.copy(host = "ssh:another")

    @Test fun paneWarningUsesTheAgentAndNeverClaimsTheShellTitleIsTheRunningProgram() {
        val target = requireNotNull(closeTarget(CloseKind.PANE, pi, listOf(pi, shell)))
        assertEquals("검토", target.name)
        assertEquals("local › beardr › 개발", target.path)
        assertEquals("이 pane에서 실행 중인 pi도 함께 종료됩니다.", target.warning)
        val unknown = requireNotNull(closeTarget(CloseKind.PANE, shell, listOf(pi, shell)))
        assertEquals("프로그램", unknown.pane.program)
        assertFalse(unknown.warning.contains("zsh"))
    }

    @Test fun tabConfirmationCountsAllAndOnlyMembersOnTheSameHost() {
        val panes = listOf(pi, remote, shell)
        val target = requireNotNull(closeTarget(CloseKind.TAB, pi, panes))
        assertEquals("개발", target.name)
        assertEquals(listOf("pi", "프로그램"), target.members.map { it.program })
        assertTrue(target.warning.contains("pane 2개"))
        assertTrue(target.stillMatches(panes.reversed()))
        assertFalse(target.stillMatches(listOf(pi, remote)))
        assertFalse(target.stillMatches(listOf(pi, shell.copy(terminal = "new"))))
        assertFalse(target.stillMatches(listOf(pi, shell.copy(agent = "codex"))))
    }

    @Test fun treeEmitsEmptyParentAndChildrenTogetherAtTheFirstRepoMember() {
        val linked = pi.copy(repoKey = "repo", linkedWorktree = true, emptyParents = listOf(EmptyWorkspace("root", "Main")))
        val unrelated = shell.copy(workspaceId = "w2")
        val otherLinked = linked.copy(workspaceId = "w3")
        val workspaces = sidebarWorkspaces(listOf(linked, unrelated, otherLinked))
        assertEquals(listOf("root", "w1", "w3", "w2"), workspaces.map { it.id })
        assertEquals(listOf(false, true, true, false), workspaces.map { it.indented })
        assertTrue(workspaces.first().panes.isEmpty())
    }
}
