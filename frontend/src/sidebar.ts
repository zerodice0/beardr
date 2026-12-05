import { byId } from './editor.ts';

type View = 'panes' | 'settings';
const key = 'beardrView';

function currentView(): View | undefined {
  const view = history.state?.[key];
  return view === 'panes' || view === 'settings' ? view : undefined;
}

export function bindSidebar(options: {
  onTriggerPointerDown(event: PointerEvent): void;
  beforeViewOpen(): void;
  onDrawerOpen(): void;
  onSettingsOpen(): void;
}) {
  const workbench = byId('workbench');
  const drawer = byId<HTMLDialogElement>('pane-drawer');
  const rail = byId('pane-rail');
  const panel = byId('pane-panel');
  const menu = byId('pane-menu');
  const heading = byId('pane-toggle');
  const settings = byId('settings-screen');
  const openSettings = byId('open-settings');
  const closeSettings = byId('close-settings');
  const narrow = matchMedia('(max-width: 1023px)');
  let leaving = false;

  function sync() {
    const view = currentView();
    const wasSettings = !settings.hidden;
    const wasDrawer = drawer.open;
    const focusWasInPanel = panel.contains(document.activeElement);
    const showSettings = view === 'settings';
    const showDrawer = narrow.matches && view === 'panes';

    if ((showDrawer && !wasDrawer) || (showSettings && !wasSettings)) options.beforeViewOpen();
    if (wasDrawer && !showDrawer) drawer.close();
    const parent = narrow.matches ? drawer : rail;
    if (panel.parentElement !== parent) parent.append(panel);
    rail.hidden = narrow.matches;
    rail.inert = showSettings;
    settings.hidden = !showSettings;
    workbench.classList.toggle('settings-open', showSettings);
    heading.tabIndex = narrow.matches ? 0 : -1;
    heading.setAttribute('aria-disabled', String(!narrow.matches));
    for (const trigger of [menu, heading]) {
      trigger.setAttribute('aria-expanded', String(!narrow.matches || showDrawer));
    }

    if (showSettings && !wasSettings) {
      options.onSettingsOpen();
      closeSettings.focus();
    } else if (showDrawer && !wasDrawer) {
      drawer.showModal();
      if (wasSettings) openSettings.focus();
      else panel.querySelector<HTMLButtonElement>('.pane-choice[aria-current="true"]:not(:disabled)')?.focus();
      options.onDrawerOpen();
    } else if (!showSettings && !showDrawer && (wasSettings || wasDrawer || focusWasInPanel)) {
      (narrow.matches ? menu : openSettings).focus();
    }
  }

  function enter(view: View) {
    if (leaving || currentView() === view) return;
    history.pushState({ ...history.state, [key]: view }, '');
    sync();
  }

  function back() {
    if (leaving || !currentView()) return;
    leaving = true;
    history.back();
  }

  for (const trigger of [menu, heading]) {
    trigger.addEventListener('pointerdown', event => { if (narrow.matches) options.onTriggerPointerDown(event); });
    trigger.addEventListener('click', () => { if (narrow.matches) enter('panes'); });
  }
  byId('close-drawer').addEventListener('click', back);
  drawer.addEventListener('cancel', event => { event.preventDefault(); back(); });
  let pointerOnBackdrop = false;
  drawer.addEventListener('pointerdown', event => { pointerOnBackdrop = event.target === drawer; });
  drawer.addEventListener('click', event => { if (event.target === drawer && pointerOnBackdrop) back(); });
  openSettings.addEventListener('pointerdown', options.onTriggerPointerDown);
  openSettings.addEventListener('click', () => enter('settings'));
  closeSettings.addEventListener('click', back);
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !event.defaultPrevented && !settings.hidden && !document.querySelector('dialog[open]')) {
      event.preventDefault();
      back();
    }
  });
  window.addEventListener('popstate', () => { leaving = false; sync(); });
  narrow.addEventListener('change', sync);
  sync();

  return { closeDrawer() { if (drawer.open) back(); } };
}
