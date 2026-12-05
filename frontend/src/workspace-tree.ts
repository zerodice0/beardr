import type { PaneInfo, WorkspaceInfo } from './transport.ts';

interface WorkspaceRow {
  name: WorkspaceInfo;
  items: PaneInfo[];
  indented: boolean;
}

/** Match herdr's sidebar: emit each repository at its first member, parents first. */
export function workspaceRows(panes: PaneInfo[]): WorkspaceRow[] {
  const byId = new Map<string, WorkspaceRow>();
  for (const pane of panes) {
    const row = byId.get(pane.workspace.id);
    if (row) row.items.push(pane);
    else byId.set(pane.workspace.id, { name: pane.workspace, items: [pane], indented: false });
  }
  for (const { name } of byId.values()) {
    if (!name.worktree?.isLinkedWorktree) continue;
    for (const parent of name.worktree.emptyParents ?? []) {
      if (!byId.has(parent.id)) byId.set(parent.id, { name: parent, items: [], indented: false });
    }
  }
  // Stable fallback for demo panes and older gateways that do not send order.
  const rows = [...byId.values()].sort((a, b) => (a.name.order ?? Infinity) - (b.name.order ?? Infinity));
  const repositories = new Map<string, { parents: WorkspaceRow[]; children: WorkspaceRow[] }>();
  for (const row of rows) {
    const worktree = row.name.worktree;
    if (!worktree) continue;
    const repo = repositories.get(worktree.repoKey) ?? { parents: [], children: [] };
    repositories.set(worktree.repoKey, repo);
    (worktree.isLinkedWorktree ? repo.children : repo.parents).push(row);
  }
  const emitted = new Set<string>();
  return rows.flatMap(row => {
    const key = row.name.worktree?.repoKey;
    const repo = key && repositories.get(key);
    if (!key || !repo || !repo.parents.length || !repo.children.length) return [row];
    if (emitted.has(key)) return [];
    emitted.add(key);
    return [...repo.parents, ...repo.children.map(child => ({ ...child, indented: true }))];
  });
}
