import assert from 'node:assert/strict';
import test from 'node:test';
import { initialPane, rememberPane } from '../src/last-pane.ts';
import type { HostStatus, PaneInfo } from '../src/transport.ts';

function pane(machineId: string, paneId: string): PaneInfo {
  return {
    paneId, terminalId: `terminal-${paneId}`, label: 'Not saved', summary: 'Not saved',
    host: { id: machineId, label: machineId, platform: 'linux' },
    workspace: { id: 'workspace', label: 'Workspace' }, tab: { id: 'tab', label: 'Tab' },
  };
}

const first = pane('local', 'first');
const sameId = pane('local', 'shared-id');
const sameHost = pane('remote', 'other-pane');
const last = pane('remote', 'shared-id');
const panes = [first, sameId, sameHost, last];
const hosts: HostStatus[] = [
  { ...first.host, status: 'local', stale: false, updatedAt: null },
  { ...last.host, status: 'connected', stale: false, updatedAt: null },
];

function storageWith(value?: string) {
  const entries = new Map<string, string>();
  const storage = {
    getItem: (key: string) => value ?? entries.get(key) ?? null,
    setItem: (key: string, data: string) => { entries.set(key, data); },
  };
  return { storage, entries };
}

test('remember only the host and pane IDs; restore only an exact match of both', () => {
  const { storage, entries } = storageWith();
  rememberPane(storage, first);
  rememberPane(storage, last);
  assert.deepEqual([...entries.values()].map(raw => JSON.parse(raw)), [{ machineId: 'remote', paneId: 'shared-id' }]);
  assert.equal(initialPane(panes, hosts, storage).pane, last);
  assert.equal(initialPane([first, sameId, sameHost], hosts, storage).pane, first);
});

test('fall back to the first selectable pane for missing or invalid storage', () => {
  for (const data of [undefined, 'invalid JSON', '{}', '{"machineId":"remote","paneId":2}']) {
    const { storage } = storageWith(data);
    assert.equal(initialPane([last, first], [hosts[0]], storage).pane, first);
  }
  assert.equal(initialPane([last], [hosts[0]], undefined).pane, undefined);
});

test('a remembered remote pane must still be shared and selectable', () => {
  const { storage } = storageWith();
  rememberPane(storage, last);
  for (const currentHosts of [undefined, [hosts[0]], [hosts[0], { ...hosts[1], stale: true }]]) {
    assert.equal(initialPane([last, first], currentHosts, storage).pane, first);
  }
});

test('an absent or connecting remote host can restore its exact pane once after it becomes selectable', () => {
  const { storage } = storageWith();
  rememberPane(storage, last);
  for (const currentHosts of [undefined, [hosts[0]], [hosts[0], { ...hosts[1], status: 'connecting' as const }]]) {
    const { pane, deferred } = initialPane(panes, currentHosts, storage, undefined, 1000);
    assert.equal(pane, first);
    assert.ok(deferred);
    assert.equal(deferred.take(panes, currentHosts, 2000), undefined);
    assert.equal(deferred.take([first, sameId, sameHost], hosts, 3000), undefined);
    assert.equal(deferred.take(panes, hosts, 30_999), last);
    assert.equal(deferred.take(panes, hosts, 30_999), undefined);
  }
});

test('deferred restore expires, can be cancelled, and does not override a usable push target', () => {
  const { storage } = storageWith();
  rememberPane(storage, last);
  const waiting = [hosts[0], { ...hosts[1], status: 'connecting' as const }];
  const { deferred: expired } = initialPane(panes, waiting, storage, undefined, 1000);
  assert.ok(expired);
  assert.equal(expired.take(panes, hosts, 31_000), undefined);
  const { deferred: cancelled } = initialPane(panes, waiting, storage);
  assert.ok(cancelled);
  cancelled.cancel();
  assert.equal(cancelled.take(panes, hosts, performance.now()), undefined);
  assert.equal(initialPane(panes, waiting, storage, { machineId: 'local', paneId: 'first' }).deferred, undefined);
  assert.equal(initialPane([first], hosts, storage).deferred, undefined, 'A ready host with a missing pane does not defer');
});

test('a selectable pushed pane wins over the last pane, but a missing pushed pane does not', () => {
  const { storage } = storageWith();
  rememberPane(storage, last);
  assert.deepEqual(initialPane(panes, hosts, storage, { machineId: 'local', paneId: 'shared-id' }),
    { pane: sameId, fromPush: true });
  assert.deepEqual(initialPane(panes, hosts, storage, { machineId: 'local', paneId: 'missing' }),
    { pane: last, fromPush: false });
});

test('blocked storage does not stop selection or throw while saving', () => {
  const denied = () => { throw new DOMException('Storage is blocked', 'SecurityError'); };
  const storage = { getItem: denied, setItem: denied };
  assert.doesNotThrow(() => rememberPane(storage, last));
  assert.equal(initialPane(panes, hosts, storage).pane, first);
  assert.equal(initialPane(panes, hosts, undefined).pane, first);
});
