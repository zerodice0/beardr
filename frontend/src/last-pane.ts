import { hostAllowsPane, type HostStatus, type PaneInfo } from './transport.ts';

const storageKey = 'beardr.last-pane.v1';
type PaneTarget = { machineId: string; paneId: string };
type PaneStorage = Pick<Storage, 'getItem' | 'setItem'>;

function loadLastPane(storage: PaneStorage | undefined): PaneTarget | undefined {
  try {
    const raw = storage?.getItem(storageKey);
    const value: unknown = raw ? JSON.parse(raw) : undefined;
    if (value && typeof value === 'object' &&
        'machineId' in value && typeof value.machineId === 'string' && value.machineId &&
        'paneId' in value && typeof value.paneId === 'string' && value.paneId) {
      return { machineId: value.machineId, paneId: value.paneId };
    }
  } catch { /* Fall back to the first selectable pane. */ }
}

export function rememberPane(storage: PaneStorage | undefined, pane: PaneInfo) {
  try {
    storage?.setItem(storageKey, JSON.stringify({ machineId: pane.host.id, paneId: pane.paneId }));
  } catch { /* Selection still works without storage. */ }
}

export function findSelectablePane(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined,
  target: PaneTarget | undefined): PaneInfo | undefined {
  if (!target || !hostAllowsPane(target.machineId, hosts)) return undefined;
  return panes.find(pane => pane.host.id === target.machineId && pane.paneId === target.paneId);
}

const remoteRestoreWindow = 30_000;

function deferredRestore(target: PaneTarget, startedAt: number) {
  let pending = true;
  return {
    cancel() { pending = false; },
    take(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined, now: number) {
      if (now - startedAt >= remoteRestoreWindow) pending = false;
      if (!pending) return undefined;
      const pane = findSelectablePane(panes, hosts, target);
      if (pane) pending = false;
      return pane;
    },
  };
}

export function initialPane(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined,
  storage: PaneStorage | undefined, pushed?: PaneTarget, startedAt = performance.now()) {
  const pushedPane = findSelectablePane(panes, hosts, pushed);
  if (pushedPane) return { pane: pushedPane, fromPush: true };
  const target = loadLastPane(storage);
  const remembered = findSelectablePane(panes, hosts, target);
  const deferred = target && target.machineId !== 'local' && !hostAllowsPane(target.machineId, hosts)
    ? deferredRestore(target, startedAt) : undefined;
  return {
    pane: remembered ?? panes.find(pane => hostAllowsPane(pane.host.id, hosts)),
    fromPush: false,
    ...(deferred && { deferred }),
  };
}
