import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { PaneInfo, WorkspaceInfo } from '../src/transport.ts';
import { workspaceRows } from '../src/workspace-tree.ts';

function workspace(id: string, order: number, repoKey?: string, isLinkedWorktree = false): WorkspaceInfo {
  return { id, label: id, order, worktree: repoKey ? { repoKey, isLinkedWorktree } : undefined };
}
function pane(workspace: WorkspaceInfo, paneId = workspace.id): PaneInfo {
  return { paneId, terminalId: paneId, label: paneId, workspace,
    tab: { id: 'tab', label: '1' }, host: { id: 'host', label: 'Host', platform: 'linux' } };
}

test('orders workspaces by the host list, placing parents first at the first member of a repository', () => {
  const parent = workspace('parent', 4, 'repo');
  const child = workspace('child', 1, 'repo', true);
  const first = workspace('first', 0);
  const unrelated = workspace('unrelated', 2, 'other-repo', true);
  const secondChild = workspace('second child', 6, 'repo', true);
  const secondParent = workspace('second parent', 5, 'repo');
  const rows = workspaceRows([pane(secondChild), pane(parent), pane(child), pane(child, 'second-pane'),
    pane(first), pane(unrelated), pane(secondParent)]);
  assert.deepEqual(rows.map(row => [row.name.id, row.indented, row.items.length]), [
    ['first', false, 1], ['parent', false, 1], ['second parent', false, 1], ['child', true, 2],
    ['second child', true, 1], ['unrelated', false, 1],
  ]);
});

test('retains an empty parent when a linked workspace has open panes', () => {
  const parent = workspace('empty', 0, 'repo');
  const child = workspace('linked', 3, 'repo', true);
  child.worktree!.emptyParents = [parent];
  const other = workspace('other', 2);
  const rows = workspaceRows([pane(other), pane(child)]);
  assert.deepEqual(rows.map(row => [row.name.id, row.indented, row.items.length]), [
    ['empty', false, 0], ['linked', true, 1], ['other', false, 1],
  ]);
});
