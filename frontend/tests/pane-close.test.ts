import assert from 'node:assert/strict';
import test from 'node:test';
import { confirmedTarget, replacementPane } from '../src/pane-close.ts';
import type { HostStatus, PaneInfo } from '../src/transport.ts';

function pane(host: string, workspace: string, tab: string, name: string): PaneInfo {
  return { paneId: name, terminalId: `term-${name}`, label: name, host: { id: host, label: host, platform: 'linux' },
    workspace: { id: workspace, label: workspace }, tab: { id: tab, label: tab } };
}
function host(id: string, stale = false): HostStatus {
  return { id, label: id, platform: 'linux', stale, status: id === 'local' ? 'local' : 'connected', updatedAt: null };
}

test('replacement prefers confirmed topology before native list order and excludes stale remotes', () => {
  const closed = pane('remote', 'w1', 't1', 'a');
  const sameTab = pane('remote', 'w1', 't1', 'b');
  const sameWorkspace = pane('remote', 'w1', 't2', 'c');
  const sameHost = pane('remote', 'w2', 't3', 'd');
  const local = pane('local', 'w1', 't1', 'e');
  const hosts = [host('remote'), host('local')];
  const remaining = [local, sameHost, sameWorkspace, sameTab];
  for (const expected of [sameTab, sameWorkspace, sameHost, local]) {
    assert.equal(replacementPane(closed, remaining, hosts), expected);
    remaining.pop();
  }
  assert.equal(replacementPane(closed, [sameTab, local], [host('remote', true), host('local')]), local);
  assert.equal(replacementPane(closed, [sameTab]), undefined);
});

test('tab confirmation includes exactly the terminals on that host and tab', () => {
  const selected = pane('remote', 'w1', 't1', 'a');
  const neighbor = pane('remote', 'w1', 't1', 'b');
  const other = pane('local', 'w1', 't1', 'c');
  assert.deepEqual(confirmedTarget(selected, 'tab', [selected, neighbor, other]),
    { kind: 'tab', hostId: 'remote', tabId: 't1', terminalIds: ['term-a', 'term-b'] });
  assert.deepEqual(confirmedTarget(selected, 'pane', [neighbor]),
    { kind: 'pane', hostId: 'remote', paneId: 'a', terminalId: 'term-a' });
});
