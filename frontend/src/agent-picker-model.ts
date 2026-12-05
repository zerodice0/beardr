import { agentStatus, displayText, workspaceName } from './pane-display.ts';
import type { AgentStatus, HostStatus, PaneInfo } from './transport.ts';

export const pickerStates = ['blocked', 'done', 'working', 'idle', 'unknown'] as const;
export type PickerState = AgentStatus | 'unknown';
export type PickerSort = 'attention' | 'recent';

export interface AgentPickerFilters {
  name: string;
  machine: string;
  project: string;
  state: PickerState | '';
  sort: PickerSort;
}

export interface AgentPickerRow {
  pane: PaneInfo;
  name: string;
  machine: string;
  machineOrder: number;
  workspace: string;
  project: string;
  state: PickerState;
  sequence: number;
  summary: string;
  available: boolean;
}

export function agentPickerKey(pane: PaneInfo): string {
  return JSON.stringify([pane.host.id, pane.paneId, pane.terminalId]);
}

/** The gateway lists only allowed hosts. Do not infer remote membership from cached panes. */
export function agentPickerRows(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined): AgentPickerRow[] {
  const remotes = hosts?.filter(host => host.id !== 'local') ?? [];
  const byHost = new Map(remotes.map((host, index) => [host.id, { host, index: index + 1 }]));
  const local = hosts?.find(host => host.id === 'local');
  return panes.flatMap(pane => {
    const machine = pane.host.id === 'local' ? { host: local, index: 0 } : byHost.get(pane.host.id);
    const name = displayText(pane.agentName, 80) || displayText(pane.agent, 80);
    if (!machine || !name) return [];
    const { host, index } = machine;
    const workspace = workspaceName(pane.workspace);
    const seq = pane.stateChangeSeq;
    return [{
      pane, name, workspace,
      machine: displayText(host?.label ?? pane.host.label, 80) || pane.host.id,
      machineOrder: index,
      project: displayText(pane.workspace.repoName) || workspace,
      state: agentStatus(pane.agentStatus) ?? 'unknown',
      sequence: typeof seq === 'number' && Number.isSafeInteger(seq) && seq >= 0 ? seq : 0,
      summary: displayText(pane.summary),
      available: !host || (!host.stale && (host.status === 'local' || host.status === 'connected')),
    }];
  });
}

export function filterAgents(rows: readonly AgentPickerRow[], filters: AgentPickerFilters): AgentPickerRow[] {
  const words = normalizeName(filters.name).trim().split(/\s+/u).filter(Boolean);
  return rows.filter(row =>
    (!filters.machine || row.pane.host.id === filters.machine)
    && (!filters.project || row.project === filters.project)
    && (!filters.state || row.state === filters.state)
    && words.every(word => normalizeName(row.name).includes(word))
  ).sort((a, b) => {
    const priority = filters.sort === 'attention' ? pickerStates.indexOf(a.state) - pickerStates.indexOf(b.state) : 0;
    // State counters are relative to a herdr server, never to another machine.
    const sequence = () => filters.sort === 'recent' ? b.sequence - a.sequence : a.sequence - b.sequence;
    return priority || a.machineOrder - b.machineOrder || sequence()
      || compareId(a.pane.paneId, b.pane.paneId) || compareId(a.pane.terminalId, b.pane.terminalId);
  });
}

function normalizeName(name: string): string { return name.normalize('NFC').toLowerCase(); }
function compareId(a: string, b: string): number { return a < b ? -1 : a > b ? 1 : 0; }
