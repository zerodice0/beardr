import assert from 'node:assert/strict';
import test from 'node:test';
import { blockedPanes, nextBlockedPane, startJump } from '../src/attention-return.ts';
import { paneKey } from '../src/pane-shortcuts.ts';
import type { HostStatus, PaneInfo } from '../src/transport.ts';

function host(id: string, stale = false): HostStatus {
  return { id, label: `Machine ${id}`, platform: 'linux', status: id === 'local' ? 'local' : 'connected', stale, updatedAt: null };
}
function pane(id: string, machine: string, sequence: number, state?: PaneInfo['agentStatus'], name: string | null = id): PaneInfo {
  return { paneId: id, terminalId: `term-${id}`, label: `Pane ${id}`, host: { id: machine, label: machine, platform: 'linux' },
    workspace: { id: 'w1', label: 'w' }, tab: { id: 't1', label: '1' }, stateChangeSeq: sequence,
    ...(name && { agentName: name }), ...(state && { agentStatus: state }) };
}
const ids = (panes: readonly (PaneInfo | undefined)[]) => panes.map(item => item?.paneId);
const hosts = [host('local'), host('alpha'), host('stale', true)];

test('blocked agents follow machine order, then oldest state change within each machine, and skip unreachable hosts', () => {
  const inputs = [pane('a2', 'alpha', 5, 'blocked'), pane('l2', 'local', 900, 'blocked'), pane('a1', 'alpha', 1, 'blocked'),
    pane('l1', 'local', 3, 'blocked'), pane('done', 'local', 1, 'done'), pane('old', 'stale', 1, 'blocked'),
    pane('gone', 'removed', 1, 'blocked'), pane('terminal', 'local', 1, 'blocked', null)];
  assert.deepEqual(ids(blockedPanes(inputs, hosts)), ['l1', 'l2', 'a1', 'a2']);
  assert.deepEqual(ids(blockedPanes(inputs, undefined)), ['l1', 'l2']);
});

test('next blocked agent cycles past the current pane and is absent when only the current pane waits', () => {
  const [l1, l2, a1] = [pane('l1', 'local', 1, 'blocked'), pane('l2', 'local', 2, 'blocked'), pane('a1', 'alpha', 1, 'blocked')];
  const work = pane('work', 'local', 1, 'working');
  const all = [a1, l2, work, l1];
  assert.equal(nextBlockedPane(all, hosts, work)?.paneId, 'l1');
  assert.equal(nextBlockedPane(all, hosts, l1)?.paneId, 'l2');
  assert.equal(nextBlockedPane(all, hosts, a1)?.paneId, 'l1');
  assert.equal(nextBlockedPane(all, hosts, undefined)?.paneId, 'l1');
  assert.equal(nextBlockedPane([l1, work], hosts, l1), undefined);
  assert.equal(nextBlockedPane([l1, work], hosts, work)?.paneId, 'l1');
  assert.equal(nextBlockedPane([work], hosts, work), undefined);
});

test('a same-numbered pane id on another machine is a different return target', () => {
  const local = pane('1', 'local', 1, 'blocked');
  const remote = pane('1', 'alpha', 1, 'blocked');
  assert.notEqual(paneKey(local), paneKey(remote));
  assert.equal(nextBlockedPane([local, remote], hosts, local)?.host.id, 'alpha');
});

test('chained jumps keep the first origin, while a jump from an unrelated pane starts a new one', () => {
  const origin = pane('origin', 'local', 1, 'working');
  const first = pane('first', 'local', 1, 'blocked');
  const second = pane('second', 'alpha', 1, 'blocked');
  const unrelated = pane('unrelated', 'local', 1, 'idle');
  const one = startJump(undefined, origin, first);
  assert.deepEqual(one, { origin: paneKey(origin), target: paneKey(first) });
  const two = startJump(one, first, second);
  assert.deepEqual(two, { origin: paneKey(origin), target: paneKey(second) });
  assert.deepEqual(startJump(two, unrelated, first), { origin: paneKey(unrelated), target: paneKey(first) });
  assert.equal(startJump(undefined, undefined, first), undefined);
});
