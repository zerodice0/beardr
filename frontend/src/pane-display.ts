import { paneColors, type AgentStatus, type PaneColor, type PaneGroup } from './transport.ts';

/** herdr's agent states in the words its sidebar implies. */
export const statusNames: Record<AgentStatus, string> = {
  working: '작업 중', blocked: '입력 필요', done: '완료', idle: '대기',
};

// C0/C1 controls become spaces; zero-width and bidi overrides are dropped (ZWJ stays for emoji).
const controls = /\p{Cc}+/gu;
const invisible = /[\u200b\u200e\u200f\u061c\ufeff\u202a-\u202e\u2066-\u2069]/g;

/**
 * Pane names and summaries can come from pane output. The gateway already
 * cleans them; clean again so a remote or older gateway cannot inject layout
 * tricks. Always render the result with textContent.
 */
export function displayText(value: unknown, max = 160): string {
  if (typeof value !== 'string') return '';
  const chars = Array.from(value.replace(invisible, '').replace(controls, ' ').replace(/\s+/g, ' ').trim());
  if (chars.length <= max) return chars.join('');
  return `${chars.slice(0, max - 1).join('').trimEnd()}…`;
}

export function agentStatus(value: unknown): AgentStatus | undefined {
  return typeof value === 'string' && Object.hasOwn(statusNames, value) ? value as AgentStatus : undefined;
}

export function paneColor(value: unknown): PaneColor | undefined {
  return paneColors.find(color => color === value);
}

/** The drawer alone shortens shell titles; the shared pane label is unchanged. */
export function terminalRowName(pane: { paneId: string; label: string; fullLabel?: string; cwdName?: string }) {
  const fullLabel = displayText(pane.fullLabel, Infinity);
  const label = displayText(pane.label, 80);
  // The gateway uses the pane ID in place of a missing title.
  const original = fullLabel || (label !== pane.paneId ? displayText(pane.label, Infinity) : '');
  const cwd = displayText(pane.cwdName, 80);
  // Split at the last delimiter so folder names can themselves contain ` - `.
  const shellTitle = original.match(/^(\/.*|~(?:\/.*)?) - ([\p{L}\p{N}_][\p{L}\p{N}_.+-]*)$/u);
  let name = original ? label || displayText(original, 80) : cwd || pane.paneId;
  if (shellTitle) {
    const path = shellTitle[1].replace(/\/+$/, '');
    const folder = cwd || path.slice(path.lastIndexOf('/') + 1) || '/';
    name = displayText(`${shellTitle[2]} · ${folder}`, 80);
  }
  return { name, title: original || name };
}

export function workspaceName(workspace: PaneGroup): string {
  return displayText(workspace.label, 80) || workspace.id;
}

/** Unnamed tabs still group their panes, but their automatic labels need no row. */
export function tabName(tab: PaneGroup): string | undefined {
  const label = displayText(tab.label, 80);
  return label && label !== tab.id && !/^\d+$/.test(label) ? label : undefined;
}

export type HeadingState = AgentStatus | 'unknown';
export const headingStateNames: Record<HeadingState, string> = { ...statusNames, unknown: '상태 알 수 없음' };

/**
 * What the top bar says about a pane, in priority order: the agent's state,
 * where it lives (the workspace; the machine only when it is a saved one; the
 * tab only when someone named it), and what it is doing now. The pane's own
 * name is the fallback for "doing now"; next to a summary it is a short alias.
 */
export interface Heading {
  state?: HeadingState;
  place: string[];
  alias?: string;
  doing: string;
}

export function paneHeading(pane: {
  host: { id: string; label: string }; workspace: PaneGroup; tab: PaneGroup; paneId: string;
  label: string; agent?: string; agentStatus?: unknown; summary?: unknown;
}, remote: boolean): Heading {
  const state = agentStatus(pane.agentStatus) ?? (pane.agent ? 'unknown' : undefined);
  const place = [
    ...remote ? [displayText(pane.host.label, 80) || pane.host.id] : [],
    workspaceName(pane.workspace),
    ...[tabName(pane.tab)].filter(name => name !== undefined),
  ];
  const name = displayText(pane.label, 80) || pane.paneId;
  const summary = displayText(pane.summary);
  return summary ? { state, place, alias: name, doing: summary } : { state, place, doing: name };
}
