import assert from 'node:assert/strict';
import test from 'node:test';
import { navigablePanes, paneKey, workspacePanes } from '../src/pane-shortcuts.ts';
import type { HostStatus, PaneInfo } from '../src/transport.ts';

function pane(host: string, id: string, workspace: string, tab: string): PaneInfo {
  return { paneId: id, terminalId: id, label: id, host: { id: host, label: host, platform: 'linux' },
    workspace: { id: workspace, label: workspace }, tab: { id: tab, label: tab } };
}
function host(id: string, stale = false): HostStatus {
  return { id, label: id, platform: 'linux', stale, status: id === 'local' ? 'local' : 'connected', updatedAt: null };
}

test('shortcut traversal uses the active host and workspace, keeping pane order within sidebar tabs', () => {
  const active = pane('local', '1', 'a', 'x');
  const sameTab = pane('local', '2', 'a', 'x');
  const otherTab = pane('local', '3', 'a', 'y');
  const differentWorkspace = pane('local', '4', 'b', 'x');
  const differentHost = pane('remote', '1', 'a', 'x');
  const input = [active, otherTab, differentWorkspace, differentHost, sameTab];
  assert.deepEqual(workspacePanes(input, active), [active, sameTab, otherTab]);
  assert.deepEqual(workspacePanes(input, differentHost), [differentHost]);
  assert.deepEqual(workspacePanes(input.slice(1), active), []);
  assert.notEqual(paneKey(active), paneKey(differentHost));
});

test('shortcut targets exclude removed or stale hosts, even if their pane data is cached', () => {
  const local = pane('local', '1', 'a', 'x');
  const stale = pane('stale', '1', 'a', 'x');
  const remote = pane('remote', '1', 'a', 'x');
  const revoked = pane('revoked', '1', 'a', 'x');
  const inputs = [local, stale, remote, revoked];
  assert.deepEqual(navigablePanes(inputs, [host('local'), host('stale', true), host('remote')]), [local, remote]);
  assert.deepEqual(navigablePanes(inputs), [local]);
});
