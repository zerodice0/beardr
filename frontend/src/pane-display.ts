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

function groupNumber(group: PaneGroup): string | undefined {
  return Number.isInteger(group.number) && group.number! > 0 ? String(group.number) : undefined;
}

/** herdr shows a workspace as its number and label (for example `1 ~`). */
export function workspaceName(workspace: PaneGroup): { number?: string; label: string } {
  return { number: groupNumber(workspace), label: displayText(workspace.label, 80) || workspace.id };
}

/**
 * An unnamed tab is labelled with its own number. Alone in its workspace it
 * adds nothing, so it is omitted; next to other tabs it reads `탭 2`.
 */
export function tabName(tab: PaneGroup, tabsInWorkspace: number): string | undefined {
  const label = displayText(tab.label, 80) || tab.id;
  const unnamed = label === groupNumber(tab) || /^\d+$/.test(label);
  if (!unnamed) return label;
  return tabsInWorkspace > 1 ? `탭 ${label}` : undefined;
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
    workspaceName(pane.workspace).label,
    ...[tabName(pane.tab, 1)].filter(name => name !== undefined),
  ];
  const name = displayText(pane.label, 80) || pane.paneId;
  const summary = displayText(pane.summary);
  return summary ? { state, place, alias: name, doing: summary } : { state, place, doing: name };
}
