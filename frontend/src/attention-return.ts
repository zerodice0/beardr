import { agentPickerRows, filterAgents } from './agent-picker-model.ts';
import { displayText } from './pane-display.ts';
import { navigablePanes, paneKey } from './pane-shortcuts.ts';
import type { HostStatus, PaneInfo } from './transport.ts';

/** Agents waiting for an answer on reachable machines, in the picker's attention order. */
export function blockedPanes(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined): PaneInfo[] {
  return filterAgents(agentPickerRows(panes, hosts),
    { name: '', machine: '', project: '', state: 'blocked', sort: 'attention' })
    .filter(row => row.available).map(row => row.pane);
}

/** The blocked agent after the current one, wrapping around. Returns nothing when no other agent is blocked. */
export function nextBlockedPane(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined,
  current?: PaneInfo): PaneInfo | undefined {
  const blocked = blockedPanes(panes, hosts);
  const key = current && paneKey(current);
  const index = blocked.findIndex(pane => paneKey(pane) === key);
  if (index < 0) return blocked[0];
  return blocked.length > 1 ? blocked[(index + 1) % blocked.length] : undefined;
}

export interface AttentionJump { origin: string; target: string }

/** Keep the pane to return to when jumping on from a pane that was itself reached by a jump. */
export function startJump(jump: AttentionJump | undefined, current: PaneInfo | undefined, target: PaneInfo):
  AttentionJump | undefined {
  if (!current) return undefined;
  const key = paneKey(current);
  return { origin: jump?.target === key ? jump.origin : key, target: paneKey(target) };
}

export function createAttentionReturn(next: HTMLButtonElement, back: HTMLButtonElement,
  choose: (pane: PaneInfo) => void) {
  let panes: readonly PaneInfo[] = [];
  let hosts: readonly HostStatus[] | undefined;
  let current: PaneInfo | undefined;
  let jump: AttentionJump | undefined;

  function render() {
    const key = current && paneKey(current);
    // The return path only lasts while the user stays on the pane the jump reached.
    if (jump && jump.target !== key) jump = undefined;
    const waiting = blockedPanes(panes, hosts).filter(pane => paneKey(pane) !== key).length;
    next.hidden = waiting === 0;
    if (waiting) {
      next.textContent = `응답 필요 ${waiting}`;
      next.setAttribute('aria-label', `응답이 필요한 에이전트 ${waiting}개, 다음 에이전트로 이동`);
    }
    const origin = jump && navigable().find(pane => paneKey(pane) === jump!.origin);
    if (jump && !origin) jump = undefined;
    back.hidden = !origin;
    if (origin) {
      const name = displayText(origin.label, 80) || '이름 없는 pane';
      back.textContent = '← 원래 pane';
      back.setAttribute('aria-label', `원래 pane으로 복귀: ${name}`);
      back.title = name;
    }
  }
  const navigable = () => navigablePanes(panes, hosts);

  next.onclick = () => {
    const target = nextBlockedPane(panes, hosts, current);
    if (!target) return;
    const started = startJump(jump, current, target);
    choose(target);
    jump = started;
    render();
  };
  back.onclick = () => {
    const origin = jump && navigable().find(pane => paneKey(pane) === jump!.origin);
    jump = undefined;
    if (origin) choose(origin);
    render();
  };
  return {
    update(nextPanes: readonly PaneInfo[], nextHosts: readonly HostStatus[] | undefined, selected?: PaneInfo) {
      panes = nextPanes;
      hosts = nextHosts;
      current = selected;
      render();
    },
  };
}
