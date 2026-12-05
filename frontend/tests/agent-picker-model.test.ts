import assert from 'node:assert/strict';
import test from 'node:test';
import { agentPickerKey, agentPickerRows, filterAgents, type AgentPickerFilters } from '../src/agent-picker-model.ts';
import type { HostStatus, PaneInfo } from '../src/transport.ts';

function host(id: string, stale = false): HostStatus {
  return { id, label: `Machine ${id}`, platform: 'linux', status: id === 'local' ? 'local' : 'connected', stale, updatedAt: null };
}
function pane(id: string, machine: string, sequence: number, state: PaneInfo['agentStatus'], name = id): PaneInfo {
  return { paneId: id, terminalId: `term-${id}`, label: `Pane ${id}`, host: { id: machine, label: machine, platform: 'linux' },
    workspace: { id: 'w1', label: `Checkout ${machine}`, repoName: 'beardr' }, tab: { id: 't1', label: '1' },
    stateChangeSeq: sequence, agentName: name, agentStatus: state, summary: '\u202eTesting\tselection' };
}
const defaultFilters: AgentPickerFilters = { name: '', machine: '', project: '', state: '', sort: 'attention' };
const ids = (rows: ReturnType<typeof filterAgents>) => rows.map(row => row.pane.paneId);

test('attention sorts by state, then machine order, then oldest state change on that machine', () => {
  const inputs = [pane('working', 'local', 100, 'working'), pane('idle', 'zulu', 2, 'idle'),
    pane('done', 'alpha', 1, 'done'), pane('older', 'local', 999, 'blocked'), pane('newer', 'local', 1000, 'blocked'),
    pane('blocked-first', 'zulu', 40, 'blocked'), pane('blocked-last', 'alpha', 1, 'blocked'),
    pane('unknown', 'local', 0, undefined)];
  const rows = agentPickerRows(inputs, [host('zulu'), host('alpha'), host('local')]);
  assert.deepEqual(ids(filterAgents(rows, defaultFilters)),
    ['older', 'newer', 'blocked-first', 'blocked-last', 'done', 'working', 'idle', 'unknown']);
  assert.deepEqual(ids(filterAgents(rows, { ...defaultFilters, sort: 'recent' })),
    ['newer', 'older', 'working', 'unknown', 'blocked-first', 'idle', 'blocked-last', 'done']);
});

test('name search intersects machine, project, and status filters; repository names group worktrees across hosts', () => {
  const local = pane('local-hit', 'local', 1, 'done', 'Beaver 한글');
  const remote = pane('remote-hit', 'alpha', 2, 'done', '[Main] Beaver 한글');
  const working = pane('working', 'alpha', 1, 'working', 'Beaver 한글');
  const another = pane('another', 'alpha', 1, 'done', 'Beaver 한글');
  another.workspace = { id: 'w2', label: 'another' };
  const rows = agentPickerRows([local, remote, working, another], [host('local'), host('alpha')]);
  const filters = { ...defaultFilters, name: `${'한글'.normalize('NFD')}  BEAVER`, project: 'beardr', state: 'done' as const };
  assert.deepEqual(ids(filterAgents(rows, filters)), ['local-hit', 'remote-hit']);
  assert.deepEqual(ids(filterAgents(rows, { ...filters, machine: 'alpha' })), ['remote-hit']);
  assert.deepEqual(ids(filterAgents(rows, { ...defaultFilters, project: 'another' })), ['another']);
  assert.deepEqual(ids(filterAgents(rows, { ...defaultFilters, name: 'Testing' })), []);
  assert.equal(rows.find(row => row.pane === remote)?.summary, 'Testing selection');
});

test('excludes non-agents and nonallowed hosts, blocks stale selections, and keeps same-ID panes distinct', () => {
  const local = pane('same', 'local', 20, 'idle', 'pi local');
  const remote = pane('same', 'alpha', 1, 'idle', 'pi alpha');
  const denied = pane('same', 'not-allowed', 2, 'idle', 'pi denied');
  const shell = { ...pane('shell', 'local', 0, undefined), agentName: undefined };
  const rows = agentPickerRows([local, remote, denied, shell], [host('local'), host('alpha', true)]);
  assert.deepEqual(rows.map(row => [row.pane.host.id, row.available]), [['local', true], ['alpha', false]]);
  assert.notEqual(agentPickerKey(rows[0]!.pane), agentPickerKey(rows[1]!.pane));
  assert.equal(rows[1]!.pane, remote);
  assert.deepEqual(agentPickerRows([local, remote], undefined).map(row => row.pane), [local]);
});
