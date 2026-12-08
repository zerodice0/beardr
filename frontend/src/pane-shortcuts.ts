import { displayText, tabName, workspaceName } from './pane-display.ts';
import { hostAllowsPane, type HostStatus, type PaneInfo } from './transport.ts';

export const paneKey = (pane: PaneInfo) => JSON.stringify([pane.host.id, pane.terminalId]);

export function navigablePanes(panes: readonly PaneInfo[], hosts?: readonly HostStatus[]): PaneInfo[] {
  return panes.filter(pane => hostAllowsPane(pane.host.id, hosts));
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

export function chipNames(panes: readonly PaneInfo[]): string[] {
  const multiTab = new Set(panes.map(pane => pane.tab.id)).size > 1;
  const names = panes.map(pane => {
    const name = displayText(pane.label, 80) || '이름 없는 pane';
    const tab = multiTab && tabName(pane.tab);
    return tab ? `${tab} / ${name}` : name;
  });
  const counts = new Map<string, number>();
  const unique = new Set(names);
  names.forEach(name => counts.set(name, (counts.get(name) ?? 0) + 1));
  const ordinals = new Map<string, number>();
  return names.map(name => {
    if (counts.get(name) === 1) return name;
    // A short position label only for otherwise indistinguishable choices, not a native ID.
    let position = ordinals.get(name) ?? 0;
    let label: string;
    do { label = `${++position}. ${name}`; } while (unique.has(label));
    ordinals.set(name, position);
    unique.add(label);
    return label;
  });
}

export function createPaneShortcuts(chips: HTMLElement, recent: HTMLElement, choose: (pane: PaneInfo) => void,
  close?: { enabled(): boolean; open(pane: PaneInfo, trigger: HTMLButtonElement): void }) {
  const strip = chips.querySelector<HTMLElement>('ul')!;
  const shortcuts = recent.querySelector<HTMLElement>('ul')!;
  let visited: string[] = [];
  let available = new Map<string, PaneInfo>();
  let neighbors: PaneInfo[] = [];
  let active: string | undefined;
  let descriptionId = 0;

  function recentPanes(): PaneInfo[] {
    return visited.flatMap(key => {
      const pane = key !== active && available.get(key);
      return pane ? [pane] : [];
    });
  }

  function button(pane: PaneInfo, title: string, description?: string): HTMLLIElement {
    const item = document.createElement('li');
    const control = document.createElement('button');
    const key = paneKey(pane);
    control.type = 'button';
    control.textContent = title;
    if (!description) control.title = title;
    control.dataset.paneKey = key;
    if (active === key) control.setAttribute('aria-current', 'true');
    if (description) {
      const detail = document.createElement('span');
      detail.id = `recent-pane-place-${++descriptionId}`;
      detail.textContent = description;
      control.setAttribute('aria-label', title);
      control.setAttribute('aria-describedby', detail.id);
      control.append(detail);
    }
    control.onclick = () => select(key);
    item.append(control);
    if (close?.enabled() && active === key && !description) {
      item.className = 'closable-chip';
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.className = 'chip-close';
      remove.textContent = '×';
      remove.setAttribute('aria-label', `${title} pane 닫기`);
      remove.setAttribute('aria-haspopup', 'dialog');
      remove.dataset.paneKey = key;
      remove.onclick = () => close.open(pane, remove);
      item.append(remove);
    }
    return item;
  }

  function select(key?: string) {
    const pane = key && available.get(key);
    if (pane) choose(pane);
  }

  function render(list: HTMLElement, items: PaneInfo[], labels: (pane: PaneInfo, index: number) => [string, string?]) {
    const rows = items.map((pane, index) => ({ pane, label: labels(pane, index) }));
    const next = JSON.stringify([list === strip && close?.enabled(), rows.map(({ pane, label }) => [paneKey(pane), paneKey(pane) === active, label])]);
    if (list.dataset.version === next) return false;
    list.dataset.version = next;
    const focused = list.contains(document.activeElement) ? document.activeElement as HTMLElement : undefined;
    const key = focused?.dataset.paneKey;
    const closeFocused = focused?.classList.contains('chip-close');
    const children = rows.map(({ pane, label }) => button(pane, ...label));
    list.replaceChildren(...children);
    if (key) {
      const buttons = Array.from(list.querySelectorAll<HTMLButtonElement>('button'));
      (buttons.find(button => button.dataset.paneKey === key && button.classList.contains('chip-close') === closeFocused)
        ?? buttons[0])?.focus({ preventScroll: true });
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
      const names = chipNames(neighbors);
      chips.hidden = neighbors.length <= 1;
      chips.classList.toggle('chips-with-close', Boolean(close?.enabled()));
      if (render(strip, chips.hidden ? [] : neighbors, (_, index) => [names[index]!])) {
        const current = strip.querySelector<HTMLButtonElement>('[aria-current]');
        if (current) {
          const row = chips.getBoundingClientRect();
          const choice = current.parentElement!.getBoundingClientRect();
          if (choice.left < row.left) chips.scrollLeft += choice.left - row.left;
          else if (choice.right > row.right) chips.scrollLeft += choice.right - row.right;
        }
      }
      const prior = recentPanes();
      recent.hidden = !prior.length;
      render(shortcuts, prior, pane => [displayText(pane.label, 80) || '이름 없는 pane',
        `${displayText(pane.host.label, 80) || pane.host.id} / ${workspaceName(pane.workspace)}`]);
    },
    previous() {
      const [pane] = recentPanes();
      if (pane) choose(pane);
    },
    adjacent(step: -1 | 1) {
      const current = neighbors.findIndex(pane => paneKey(pane) === active);
      if (current >= 0 && neighbors[current + step]) select(paneKey(neighbors[current + step]!));
    },
  };
}
