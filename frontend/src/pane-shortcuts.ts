import { displayText, workspaceName } from './pane-display.ts';
import type { HostStatus, PaneInfo } from './transport.ts';

export const paneKey = (pane: PaneInfo) => JSON.stringify([pane.host.id, pane.terminalId]);

export function navigablePanes(panes: readonly PaneInfo[], hosts?: readonly HostStatus[]): PaneInfo[] {
  const ready = new Set(hosts?.filter(host => !host.stale && (host.status === 'local' || host.status === 'connected'))
    .map(host => host.id) ?? ['local']);
  return panes.filter(pane => ready.has(pane.host.id));
}

export function workspacePanes(panes: readonly PaneInfo[], current?: PaneInfo): PaneInfo[] {
  if (!current || !panes.some(pane => paneKey(pane) === paneKey(current))) return [];
  const tabs = new Map<string, PaneInfo[]>();
  for (const pane of panes) {
    if (pane.host.id !== current.host.id || pane.workspace.id !== current.workspace.id) continue;
    const tab = tabs.get(pane.tab.id);
    if (tab) tab.push(pane);
    else tabs.set(pane.tab.id, [pane]);
  }
  return [...tabs.values()].flat();
}

export function createPaneShortcuts(chips: HTMLElement, recent: HTMLElement, choose: (pane: PaneInfo) => void) {
  const strip = chips.querySelector<HTMLElement>('ul')!;
  const shortcuts = recent.querySelector<HTMLElement>('ul')!;
  let visited: string[] = [];
  let available = new Map<string, PaneInfo>();
  let neighbors: PaneInfo[] = [];
  let active: string | undefined;

  function button(pane: PaneInfo, title: string, description?: string): HTMLLIElement {
    const item = document.createElement('li');
    const control = document.createElement('button');
    const key = paneKey(pane);
    control.type = 'button';
    control.textContent = title;
    control.title = description ? `${title} / ${description}` : title;
    control.dataset.paneKey = key;
    if (active === key) control.setAttribute('aria-current', 'true');
    if (description) {
      const detail = document.createElement('span');
      detail.textContent = description;
      control.append(detail);
    }
    control.onclick = () => select(key);
    item.append(control);
    return item;
  }

  function select(key?: string) {
    const pane = key && available.get(key);
    if (pane) choose(pane);
  }

  function render(list: HTMLElement, items: PaneInfo[], labels: (pane: PaneInfo) => [string, string?]) {
    const rows = items.map(pane => ({ pane, label: labels(pane) }));
    const next = JSON.stringify(rows.map(({ pane, label }) => [paneKey(pane), paneKey(pane) === active, label]));
    if (list.dataset.version === next) return false;
    list.dataset.version = next;
    const focused = list.contains(document.activeElement) && (document.activeElement as HTMLElement).dataset.paneKey;
    const children = rows.map(({ pane, label }) => button(pane, ...label));
    list.replaceChildren(...children);
    if (focused) {
      const buttons = children.map(item => item.querySelector<HTMLButtonElement>('button')!);
      (buttons.find(button => button.dataset.paneKey === focused) ?? buttons[0])?.focus({ preventScroll: true });
    }
    return true;
  }

  return {
    selected(pane: PaneInfo) {
      const key = paneKey(pane);
      visited = [key, ...visited.filter(visit => visit !== key)].slice(0, 4);
    },
    update(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined, current?: PaneInfo) {
      const reachable = navigablePanes(panes, hosts);
      available = new Map(reachable.map(pane => [paneKey(pane), pane]));
      neighbors = workspacePanes(reachable, current);
      active = current && paneKey(current);
      const multiTab = new Set(neighbors.map(pane => pane.tab.id)).size > 1;
      chips.hidden = neighbors.length <= 1;
      recent.hidden = !visited.some(key => key !== active && available.has(key));
      if (render(strip, chips.hidden ? [] : neighbors, pane => {
        const name = displayText(pane.label, 80) || pane.paneId;
        const tab = displayText(pane.tab.label, 80) || pane.tab.id;
        return [multiTab ? `${tab} / ${name}` : name];
      })) {
        const current = strip.querySelector<HTMLButtonElement>('[aria-current]');
        if (current) {
          const row = chips.getBoundingClientRect();
          const choice = current.getBoundingClientRect();
          if (choice.left < row.left) chips.scrollLeft += choice.left - row.left;
          else if (choice.right > row.right) chips.scrollLeft += choice.right - row.right;
        }
      }
      const prior = visited.flatMap(key => {
        const pane = key !== active && available.get(key);
        return pane ? [pane] : [];
      });
      render(shortcuts, prior, pane => [displayText(pane.label, 80) || pane.paneId,
        `${displayText(pane.host.label, 80) || pane.host.id} / ${workspaceName(pane.workspace)}`]);
    },
    previous() { select(visited.find(key => key !== active)); },
    adjacent(step: -1 | 1) {
      const current = neighbors.findIndex(pane => paneKey(pane) === active);
      if (current >= 0 && neighbors[current + step]) select(paneKey(neighbors[current + step]!));
    },
  };
}
