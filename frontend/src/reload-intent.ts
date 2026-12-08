const key = 'beardrAutomaticReload';
type ReloadHistory = Pick<History, 'state' | 'replaceState'>;

export function markAutomaticReload(history: ReloadHistory) {
  history.replaceState({ ...history.state, [key]: true }, '');
}

export function takeAutomaticReload(history: ReloadHistory): boolean {
  if (history.state?.[key] !== true) return false;
  const state = { ...history.state };
  delete state[key];
  history.replaceState(state, '');
  return true;
}
