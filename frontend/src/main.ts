import { FitAddon, Ghostty, Terminal } from '@zerodice0/ghostty-web';
import wasmUrl from '@zerodice0/ghostty-web/ghostty-vt.wasm?url';
import { createAgentPicker } from './agent-picker.ts';
import { bindDpad } from './dpad.ts';
import { byId, createEditor } from './editor.ts';
import { createHerdrRunner, findExactPane, requests, targetOf } from './herdr-commands.ts';
import { bindHerdrControls } from './herdr-controls.ts';
import { bindImageAttachment } from './image-attachment.ts';
import { bindKeyGesture } from './key-gesture.ts';
import { findSelectablePane, initialPane, rememberPane } from './last-pane.ts';
import { bindMachineSettings } from './machine-settings.ts';
import { dpadEntry, keyFace, loadDpadCorners, loadEntries, paneProfile, parseKeybindings, profileNames, resolveEntry,
  saveDpadCorners, saveEntries, type DpadCorners, type Keybindings, type KeyEntry, type Profile, type SendableEntry } from './keybar-model.ts';
import { chordFromData, chordName, physicalChord, physicalOptionText, resolveChord, type Latch, type ResolvedKey } from './keys.ts';
import { connectTerminalGraphics, graphicsPreference, graphicsReplaced, type GraphicsViewer } from './terminal-graphics.ts';
import { bindPaneCloseGesture, createPaneClose, replacementPane } from './pane-close.ts';
import { agentStatus, displayText, headingStateNames, paneHeading, statusNames, tabName, terminalRowName, workspaceName } from './pane-display.ts';
import { createAttentionReturn } from './attention-return.ts';
import { bindPaneHeadingGesture } from './pane-heading-gesture.ts';
import { createPreviewPoller, createPreviewScope } from './pane-preview.ts';
import { createPaneShortcuts, paneKey } from './pane-shortcuts.ts';
import './pane-shortcuts.css';
import { bindTerminalKeyboard, keyboardTargetHit } from './terminal-keyboard.ts';
import { openTerminalLink, terminalLinkHit, type LinkHit } from './terminal-links.ts';
import { bindTerminalPaste } from './terminal-paste.ts';
import { bindTerminalPinch } from './terminal-pinch.ts';
import { clampFontSize, loadTerminalPreferences, MAX_FONT_SIZE, MIN_FONT_SIZE, saveTerminalPreferences } from './terminal-preferences.ts';
import { bindOutputSearch } from './output-search.ts';
import { bindTerminalScroll } from './terminal-scroll.ts';
import { createTerminalSelection } from './terminal-selection.ts';
import { bindTerminalTouch, canReportTouch } from './terminal-touch.ts';
import { bindTerminalViewport } from './terminal-viewport.ts';
import { hostAllowsPane, type CloseTarget, type HostStatus, type NamedId, type PaneInfo, type Stream, type StreamEnd, type Transport } from './transport.ts';
import { GatewayError, isAccessDenied, readPaneCatalog } from './web-transport.ts';
import { isTransientEnd, reconnectDelay } from './reconnect.ts';
import { bindSidebar } from './sidebar.ts';
import { bindPushSettings, listenForPushSelection, type PushSelection } from './push.ts';
import { workspaceRows } from './workspace-tree.ts';
import './style.css';
const paneList = byId('pane-tree');
const paneHostNotice = byId('pane-host-notice');
const title = byId('pane-title');
const terminalLabel = byId('terminal-label');
const path = byId('pane-path');
const status = byId('connection-status');
const connectionBanner = byId('connection-banner');
const connectionIndicator = byId('connection-indicator');
const dimensions = byId('dimensions');
const paneStatus = byId('pane-status');
const gridReadout = byId('grid-readout');
const readoutFont = byId('readout-font');
const connectionAction = byId<HTMLButtonElement>('connection-action');
const container = byId('terminal');
const terminalBottom = byId<HTMLButtonElement>('terminal-bottom');
const terminalCopy = byId<HTMLButtonElement>('terminal-copy');
const pasteDialog = byId<HTMLDialogElement>('paste-dialog');
const terminalLinkDialog = byId<HTMLDialogElement>('terminal-link-dialog');
const terminalLinkUrl = byId('terminal-link-url');
const terminalLinkCopy = byId<HTMLButtonElement>('terminal-link-copy');
const terminalLinkCopyStatus = byId('terminal-link-copy-status');
const bar = byId('keybar');
const strip = byId('key-strip');
const dpadAction = byId('dpad-action');
const prevKeys = byId<HTMLButtonElement>('prev-keys');
const nextKeys = byId<HTMLButtonElement>('next-keys');
const notice = byId('key-notice');
const storageNotice = byId('storage-notice');
const openKeyboard = byId<HTMLButtonElement>('open-keyboard');
const keybarToggle = byId<HTMLButtonElement>('toggle-keybar');
const fontPanel = byId('terminal-font');
const fontSmaller = byId<HTMLButtonElement>('font-smaller');
const fontLarger = byId<HTMLButtonElement>('font-larger');
const fontSize = byId<HTMLOutputElement>('font-size');
const openEditor = createEditor();
const settingsProfile = byId<HTMLSelectElement>('settings-profile');
const settingsEdit = byId<HTMLButtonElement>('settings-edit-keybar');
const nerdFont = '"D2KodingLigature Nerd Font Mono"';
const fallbackFonts = 'ui-monospace, "DejaVu Sans Mono", monospace, "Noto Sans CJK KR", "Noto Color Emoji"';
const fontLoadTimeout = 4000;
const arrowNames = new Map([['←', '왼쪽'], ['→', '오른쪽'], ['↑', '위'], ['↓', '아래']]);

async function loadTerminalFont(): Promise<string> {
  let timer: number | undefined;
  try {
    // Canvas measures cells at open() and on size changes. Load both faces up
    // front (the same files cover all sizes), or keep the fallback for this page
    // so a late download cannot change glyphs without changing the cell grid.
    const loaded = Promise.all([400, 700].map(weight => document.fonts.load(`${weight} 15px ${nerdFont}`)))
      .then(faces => faces.every(match => match.length > 0));
    const deadline = new Promise<boolean>(resolve => { timer = window.setTimeout(() => resolve(false), fontLoadTimeout); });
    return await Promise.race([loaded, deadline]) ? `${nerdFont}, ${fallbackFonts}` : fallbackFonts;
  } catch {
    return fallbackFonts;
  } finally {
    window.clearTimeout(timer);
  }
}

function updateOverflow() {
  if (strip.hidden) return;
  const { paddingLeft, paddingRight } = getComputedStyle(strip);
  const available = strip.clientWidth - parseFloat(paddingLeft) - parseFloat(paddingRight);
  prevKeys.hidden = nextKeys.hidden = bar.scrollWidth <= available;
  updateScrollButtons();
}

function updateScrollButtons() {
  prevKeys.setAttribute('aria-disabled', String(bar.scrollLeft <= 1));
  nextKeys.setAttribute('aria-disabled', String(bar.scrollLeft + bar.clientWidth >= bar.scrollWidth - 1));
}

for (const [button, direction] of [[prevKeys, -1], [nextKeys, 1]] as const) {
  bindKeyGesture(button, () => {
    if (button.getAttribute('aria-disabled') === 'true') return;
    bar.scrollBy(direction * Math.max(44, bar.clientWidth - 44), 0);
  });
}
bar.addEventListener('scroll', updateScrollButtons);

function setStatus(text: string, ready = false, attempt?: number) {
  if (status.textContent !== text) status.textContent = text;
  if (attempt === undefined) delete connectionBanner.dataset.attempt;
  else connectionBanner.dataset.attempt = String(attempt);
  connectionBanner.dataset.ready = String(ready);
  connectionIndicator.dataset.ready = String(ready);
}

function glyph(state: string | undefined) {
  const mark = document.createElement('span');
  mark.className = 'state-glyph';
  mark.dataset.state = state ?? 'none';
  mark.setAttribute('aria-hidden', 'true');
  if (state === 'terminal') {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 10 10');
    const prompt = document.createElementNS(svg.namespaceURI, 'path');
    prompt.setAttribute('d', 'M1.25 2.5 3.75 5 1.25 7.5 M5.75 7.5H9');
    svg.append(prompt);
    mark.append(svg);
  }
  return mark;
}

function span(className: string, text: string) {
  const node = document.createElement('span');
  node.className = className;
  node.textContent = text;
  return node;
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export async function start(transport: Transport, options: {
  demo?: boolean;
  automaticReload?: boolean;
  checkAccess?: (controller?: AbortController) => Promise<boolean>;
  onSettingsOpen?: () => void;
} = {}) {
  const startedAt = performance.now();
  let pendingPush: PushSelection | undefined;
  let selectFromPush: (() => void) | undefined;
  if (!options.demo) {
    listenForPushSelection(pane => { pendingPush = pane; selectFromPush?.(); });
    bindPushSettings();
  }
  const imageAttachment = bindImageAttachment(byId<HTMLButtonElement>('attach-image'),
    byId<HTMLInputElement>('image-picker'), byId('image-status'));
  const [ghostty, initial, fontFamily] = await Promise.all([
    Ghostty.load(wasmUrl), readPaneCatalog(transport, options.checkAccess), loadTerminalFont(),
  ]);
  let { panes, hosts } = initial;
  // Use the keyboard's platform, not the remote host's. An iPad can report MacIntel.
  const isMacOS = navigator.platform.startsWith('Mac') && navigator.maxTouchPoints === 0;
  const memory = new Map<Profile, KeyEntry[]>();
  const paths = new Map<string, string>();
  let storage: Storage | undefined;
  try { storage = localStorage; } catch { /* Storage may be blocked by the browser. */ }
  const lastPaneStorage = options.demo ? undefined : storage;
  const preferences = loadTerminalPreferences(storage);
  const graphicsSettings = byId<HTMLDetailsElement>('inline-images');
  const graphicsCheckbox = byId<HTMLInputElement>('inline-images-enabled');
  const graphicsStatus = byId('inline-images-status');
  graphicsSettings.hidden = !!options.demo;
  if (!options.demo) {
    graphicsCheckbox.checked = true;
    try { graphicsCheckbox.checked = storage?.getItem(graphicsPreference) !== 'false'; } catch { /* Keep the default if storage is blocked. */ }
  }
  let session: { pane: PaneInfo; terminal: Terminal; events: AbortController; stream?: Stream; cancelPaste?: () => void;
    checkSelection?: () => void; focusKeyboard?: () => void; takeDragRelease?: () => string | undefined;
    graphics?: ReturnType<typeof connectTerminalGraphics>; graphicsViewer?: GraphicsViewer; connected?: boolean;
    scroll?: ReturnType<typeof bindTerminalScroll>;
    observer?: ResizeObserver; fitToContainer?: () => void; finished?: boolean; attempt: number } | undefined;
  function syncGraphics() {
    if (options.demo) return;
    const current = session;
    const attached = current?.connected && !current.finished;
    if (graphicsCheckbox.checked && attached && current.graphics) return;
    current?.graphics?.stop();
    if (current) current.graphics = undefined;
    if (!graphicsCheckbox.checked) {
      if (current) current.graphicsViewer = undefined;
      graphicsStatus.textContent = '이 기능을 끈 동안 pi에서는 PI_IMAGE_PROTOCOL=none으로 이미지 전송을 끌 수 있습니다.';
    } else if (!attached) {
      graphicsStatus.textContent = 'pane에 연결하면 인라인 이미지를 표시합니다.';
    } else if (current.graphicsViewer?.replaced) {
      graphicsStatus.textContent = graphicsReplaced;
    } else {
      const viewer = current.graphicsViewer ??= { id: crypto.randomUUID() };
      current.graphics = connectTerminalGraphics(current.terminal, current.pane, viewer, text => {
        if (session === current) graphicsStatus.textContent = text;
      }, () => transport.supportsGraphicsZlib === true, () => transport.supportsGraphicsWindow === true);
    }
  }
  graphicsCheckbox.addEventListener('change', () => {
    try { storage?.setItem(graphicsPreference, String(graphicsCheckbox.checked)); } catch { /* Use the choice for this page. */ }
    syncGraphics();
  });
  syncGraphics();
  const viewportSettling = bindTerminalViewport(byId('workbench'), () => session?.fitToContainer?.());
  let hidden = document.hidden;
  let hideDeadline: number | undefined;
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  let suspended: { pane: PaneInfo; graphicsViewer?: GraphicsViewer } | undefined;
  function reclaimGraphics() {
    const current = session;
    const viewer = current?.graphicsViewer;
    if (options.demo || hidden || document.hidden || !graphicsCheckbox.checked || !current || !viewer?.replaced) return;
    // A 4001 leaves a stopped socket but retains the graphics source on the terminal.
    current.graphics?.stop();
    current.graphics = undefined;
    viewer.replaced = false;
    syncGraphics();
  }
  const loadedBuild = document.querySelector<HTMLMetaElement>('meta[name="beardr-build"]')?.content;
  const updateStatus = byId('update-status');
  const reload = byId<HTMLButtonElement>('update-reload');
  reload.addEventListener('click', () => location.reload());
  let checkGeneration = 0;
  async function checkBuild() {
    if (options.demo || !loadedBuild || hidden) return;
    const generation = ++checkGeneration;
    try {
      const response = await fetch('/api/build', { signal: AbortSignal.timeout(3000) });
      if (!response.ok) return;
      const { id } = await response.json();
      if (generation !== checkGeneration || typeof id !== 'string') return;
      const changed = id !== loadedBuild;
      if (changed === !reload.hidden) return;
      connectionBanner.dataset.update = String(changed);
      reload.hidden = !changed;
      updateStatus.textContent = changed ? '새 버전이 있습니다' : '';
    } catch { /* An unreachable gateway has no update status to report. */ }
  }
  let reconnectTimer: ReturnType<typeof setTimeout> | undefined;
  let waiting: { current: NonNullable<typeof session>; checking?: AbortController; immediate?: boolean } | undefined;
  function cancelReconnect() {
    clearTimeout(reconnectTimer);
    reconnectTimer = undefined;
    waiting?.checking?.abort();
    waiting = undefined;
  }
  function reconnectNow() {
    if (!waiting || hidden) return;
    if (waiting.checking) {
      waiting.immediate = true;
      return;
    }
    const { current } = waiting;
    cancelReconnect();
    if (session === current) {
      void checkBuild();
      // An upgrade rejected before the first attach did not deliver the original choice.
      const focus = current.stream?.pendingInitialFocus ? undefined : false;
      selectPane(current.pane, { attempt: current.attempt + 1, graphicsViewer: current.graphicsViewer, focus });
    }
  }
  async function scheduleReconnect(current: NonNullable<typeof session>, reason: StreamEnd) {
    const checkAccess = reason.kind === 'error' ? options.checkAccess : undefined;
    const retry: NonNullable<typeof waiting> = { current, checking: checkAccess ? new AbortController() : undefined };
    waiting = retry;
    if (hidden && reason.kind === 'flow-control') setStatus(`출력 확인 지연으로 연결이 끊겼습니다. (${reason.code})`);
    else setStatus(reconnecting, false, current.attempt + 1);
    if (checkAccess) {
      // A WebSocket close cannot report a rejected upgrade's HTTP status. Check
      // before retrying, but keep retrying if the gateway itself is unreachable.
      const allowed = await checkAccess(retry.checking).catch(error => !isAccessDenied(error));
      if (waiting !== retry) return;
      if (!allowed) {
        cancelReconnect();
        herdr.invalidate();
        connectionAction.hidden = true;
        setStatus('이 기기를 다시 페어링하세요.');
        return;
      }
      retry.checking = undefined;
    }
    if (hidden) return;
    if (retry.immediate) reconnectNow();
    else reconnectTimer = setTimeout(reconnectNow, reconnectDelay(current.attempt + 1));
  }
  function suspendAttach() {
    const current = session;
    if (!current || current.finished) return;
    suspended = { pane: current.pane, graphicsViewer: current.graphicsViewer };
    // Clear the session before closing so neither socket can report a lost connection.
    detach();
    connectionAction.hidden = true;
  }
  function hideTab(immediate = false) {
    invalidateCommand();
    hidden = true;
    dpad.close();
    cancelGestures.forEach(cancel => cancel());
    clearTimeout(reconnectTimer);
    if (options.demo || (!immediate && hideDeadline !== undefined)) return;
    const terminal = session?.terminal;
    const composing = terminal?.isComposing;
    if (composing) {
      // This is a blur on the same pane, not a pane switch. Commit while its stream is open.
      terminal.commitComposition();
      terminal.blur();
    }
    if (immediate) {
      clearTimeout(hideTimer);
      // Let an idle input queue submit the final syllable before closing.
      if (composing) queueMicrotask(suspendAttach);
      else suspendAttach();
    } else {
      hideDeadline = Date.now() + 5000;
      hideTimer = setTimeout(suspendAttach, 5000);
    }
  }
  function showTab() {
    clearTimeout(hideTimer);
    // A background freeze can defer the timer until after the visibility event.
    if (hideDeadline !== undefined && Date.now() >= hideDeadline) suspendAttach();
    hideDeadline = undefined;
    hidden = false;
    if (!waiting) void checkBuild();
    if (suspended) {
      const { pane, graphicsViewer } = suspended;
      suspended = undefined;
      selectPane(panes.find(candidate => paneKey(candidate) === paneKey(pane)) ?? pane, { graphicsViewer, focus: false });
    } else {
      reconnectNow();
    }
    // Also clear a suspended viewer's replacement state before its new terminal is ready.
    reclaimGraphics();
    selectFromPush?.();
  }
  document.addEventListener('visibilitychange', () => { if (document.hidden) hideTab(); else showTab(); });
  window.addEventListener('pagehide', () => hideTab(true));
  window.addEventListener('pageshow', () => { if (!document.hidden) showTab(); });
  window.addEventListener('online', reconnectNow);
  const reconnecting = '다시 연결하는 중…';
  const damagedProfiles = new Set<Profile>();
  const cornerMemory = new Map<Profile, DpadCorners>();
  function profileCorners(profile: Profile) {
    const corners = cornerMemory.get(profile) ?? loadDpadCorners(storage, profile);
    cornerMemory.set(profile, corners);
    return corners;
  }
  function profileEntries(profile: Profile) {
    const cached = memory.get(profile);
    if (cached) return cached;
    const loaded = loadEntries(storage, profile);
    memory.set(profile, loaded.entries);
    if (loaded.damaged) damagedProfiles.add(profile);
    return loaded.entries;
  }
  const overflowObserver = new ResizeObserver(updateOverflow);
  overflowObserver.observe(strip);
  const held = new Set<Latch>();
  let entries: KeyEntry[] = [];
  let bindings: Keybindings = new Map();
  let bindingPending = false;
  let bindingError: string | undefined;
  let bindingGeneration = 0;
  let ready = false;
  let cancelGestures: (() => void)[] = [];
  let refreshButtons: (() => void)[] = [];
  const dpad = bindDpad(byId('direction-pad'), byId('key-actions'), {
    enabled: () => ready && !preferences.keybarCollapsed,
    mouseModeAvailable: !options.demo,
    resolve,
    press: pressKey,
    onMouseModeChange: renderBar,
  });
  terminalBottom.addEventListener('click', () => dpad.close());
  const paneButtons = new Map<string, HTMLButtonElement>();
  // Reads a pane's screen only for rows that are on screen; never attaches or takes input.
  const previews = createPreviewPoller({ read: () => transport.readPanePreview?.bind(transport) });
  const treePreviews = createPreviewScope(previews, 'pane-preview');
  document.addEventListener('visibilitychange', previews.wake);
  document.addEventListener('close', previews.wake, true);
  const keepCompositionFocused = (event: PointerEvent) => {
    // Do not let a pointer move focus before navigation can discard the preedit.
    if (event.isPrimary && event.button === 0 && session?.terminal.isComposing) event.preventDefault();
  };
  function discardComposition() {
    const terminal = session?.terminal;
    if (!terminal?.isComposing) return;
    // Chromium can emit compositionend before blur. Let Ghostty's blur
    // handler discard that preedit rather than interpreting it as a commit.
    const discard = (event: CompositionEvent) => event.stopPropagation();
    container.addEventListener('compositionend', discard, true);
    try { terminal.blur(); }
    finally { container.removeEventListener('compositionend', discard, true); }
  }
  bindKeyGesture(openKeyboard, () => {
    if (ready && session && !preferences.keybarCollapsed) {
      session.focusKeyboard?.();
    }
  });
  const pathKey = (hostId: string) => `beardr.pi.path.v1:${hostId}`;

  function showFontSize() {
    fontSize.value = `${preferences.fontSize} px`;
    fontSmaller.setAttribute('aria-disabled', String(preferences.fontSize === MIN_FONT_SIZE));
    fontLarger.setAttribute('aria-disabled', String(preferences.fontSize === MAX_FONT_SIZE));
  }

  let readoutTimer: number | undefined;
  /** The grid size only matters while the font changes: show it mid-screen for a moment. */
  function flashReadout(mode: 'grid' | 'pinch', size = preferences.fontSize) {
    readoutFont.textContent = `${Math.round(size)} px`;
    gridReadout.dataset.mode = mode;
    gridReadout.classList.add('show');
    window.clearTimeout(readoutTimer);
    readoutTimer = window.setTimeout(() => gridReadout.classList.remove('show'), 1000);
  }

  function changeFontSize(size?: number) {
    const changed = size !== undefined && size !== preferences.fontSize;
    if (changed) {
      preferences.fontSize = size;
      showFontSize();
      saveTerminalPreferences(storage, preferences);
    }
    session?.fitToContainer?.();
    if (changed) flashReadout('grid');
  }

  /**
   * Line 1: the agent's state and the workspace it works in. Line 2: what it is
   * doing now (its summary), or the pane's name when there is no summary. The
   * shape comes from paneHeading so the order can change without touching this.
   */
  function renderHeading(pane: PaneInfo) {
    const remote = pane.host.id !== 'local';
    const heading = paneHeading(pane, remote);
    const state = byId('pane-state');
    state.replaceChildren(...heading.state ? [glyph(heading.state), span('visually-hidden', headingStateNames[heading.state])] : []);
    path.replaceChildren(...heading.place.flatMap((place, index) => {
      if (index === 0) return [span(remote ? 'crumb crumb-machine' : 'crumb', place)];
      const separator = span('crumb-separator', '›');
      separator.setAttribute('aria-hidden', 'true');
      return [separator, span('crumb', place)];
    }));
    title.textContent = heading.alias ?? '';
    title.hidden = !heading.alias;
    terminalLabel.textContent = heading.alias ?? heading.doing;
    paneStatus.dataset.state = heading.state ?? 'none';
    paneStatus.textContent = heading.doing;
    paneStatus.classList.toggle('is-summary', Boolean(heading.alias));
  }

  function showKeybar(pending = false) {
    const collapsed = preferences.keybarCollapsed && !pending;
    const label = collapsed ? '키 바 펼치기' : '키 바 접기';
    strip.hidden = collapsed;
    keybarToggle.setAttribute('aria-expanded', String(!collapsed));
    keybarToggle.setAttribute('aria-label', label);
    keybarToggle.title = label;
    updateOverflow();
  }

  showFontSize();
  showKeybar();
  fontPanel.hidden = keybarToggle.hidden = false;
  fontSmaller.addEventListener('click', () => changeFontSize(clampFontSize(preferences.fontSize - 1)));
  fontLarger.addEventListener('click', () => changeFontSize(clampFontSize(preferences.fontSize + 1)));
  bindKeyGesture(keybarToggle, () => {
    preferences.keybarCollapsed = !preferences.keybarCollapsed;
    if (preferences.keybarCollapsed) {
      dpad.close();
      cancelGestures.forEach(cancel => cancel());
      held.clear();
      refreshButtons.forEach(refresh => refresh());
    }
    showKeybar();
    saveTerminalPreferences(storage, preferences);
  });

  function readPath(hostId: string): string {
    try { return paths.get(hostId) ?? storage?.getItem(pathKey(hostId)) ?? ''; }
    catch { return paths.get(hostId) ?? ''; }
  }

  function showNotice(text = '') {
    notice.classList.remove('scroll-error');
    notice.textContent = text;
    notice.hidden = !text;
  }

  async function send(resolved: ResolvedKey | { kind: 'raw'; value: string }, current = session) {
    if (!current || session !== current || terminalLinkDialog.open) return;
    if (resolved.kind === 'disabled') {
      showNotice(resolved.reason);
      return;
    }
    if (!current.stream || !ready) return;
    const pointerReport = resolved.kind === 'raw' && resolved.value.startsWith('\x1b[') &&
      'IOM<'.includes(resolved.value[2] ?? ' ');
    if (!pointerReport) current.scroll?.reset();
    showNotice();
    try {
      if (resolved.kind === 'raw') await current.stream.write(resolved.value);
      else await current.stream.sendKeys([resolved.value]);
      if (!pointerReport) current.scroll?.readPosition();
    } catch (error) {
      if (session === current && ready) showNotice(`키를 보내지 못했습니다. ${message(error)}`);
    }
  }

  function showStorageNotice(profile: Profile) {
    storageNotice.hidden = !damagedProfiles.has(profile);
    storageNotice.textContent = storageNotice.hidden ? '' :
      '저장한 키 바에 읽을 수 없는 항목이 있습니다. 다음에 저장할 때 원본을 따로 보관합니다.';
  }

  function pressKey(resolved: ResolvedKey) {
    const current = session;
    if (current && ready && resolved.kind !== 'disabled') current.terminal.commitComposition();
    return send(resolved, current);
  }

  function resolve(item: SendableEntry): ResolvedKey {
    if (!ready) return { kind: 'disabled', reason: '터미널에 연결된 뒤 키를 보낼 수 있습니다.' };
    if (item.type === 'action') {
      if (bindingPending) return { kind: 'disabled', reason: '호스트의 pi 키 설정을 읽는 중입니다.' };
      if (bindingError) return { kind: 'disabled', reason: bindingError };
    }
    return resolveEntry(item, bindings, held, session?.pane.host.platform ?? 'linux');
  }

  let commandGeneration = 0;
  function invalidateCommand() {
    commandGeneration++;
    herdr.cancel();
  }
  const herdr = bindHerdrControls(transport, {
    enabled: preferences.herdrShortcuts,
    save(enabled) {
      preferences.herdrShortcuts = enabled;
      saveTerminalPreferences(storage, preferences);
    },
    pane: () => session?.pane,
    bindings: () => bindings,
    ready: () => ready && !session?.terminal.isComposing && !hidden,
    prepare() {
      dpad.close();
      cancelGestures.forEach(cancel => cancel());
      showNotice();
    },
    focus: () => session?.terminal.focus(),
    showBar: showKeybar,
    notice: showNotice,
    literal: prefix => { void send({ kind: 'logical', value: chordName(prefix), repeats: false, caption: '' }); },
    run: (pane, command) => { void runHerdr(pane, command); },
  });
  herdr.describe();

  const outputSearch = bindOutputSearch({
    dialog: byId<HTMLDialogElement>('search-dialog'), form: byId<HTMLFormElement>('search-form'),
    input: byId<HTMLInputElement>('search-input'), status: byId('search-status'), list: byId('search-results'),
    open: byId<HTMLButtonElement>('search-open'), close: byId<HTMLButtonElement>('search-close'),
    search: () => transport.searchOutput && ((request, signal) => transport.searchOutput!(request, signal)),
    target: () => session && !session.finished ? { hostId: session.pane.host.id, terminalId: session.pane.terminalId } : undefined,
    // Only the writer may move the shared viewport; an observer can still read the results.
    jump: () => {
      const scroll = ready && session?.stream?.scroll;
      return scroll ? offsetFromBottom => scroll({ action: 'to', offsetFromBottom }) : undefined;
    },
    notice: showNotice, errorMessage: message, moved: () => session?.scroll?.readPosition(),
  });

  transport.onHerdrNotFound = async () => { await options.checkAccess?.(); };
  transport.onAccessDenied = herdr.invalidate;
  transport.onAccessChanged = () => {
    outputSearch.refresh();
    herdr.cancel(true);
    paneClose?.dismissUnsupported();
    void herdr.load(true);
    renderBar();
    renderPanes();
  };

  const runHerdr = createHerdrRunner(async (pane, command) => {
    if (hidden || !transport.herdrCommand) return;
    if (command === 'goto') { agentPicker.open(); return; }
    const target = targetOf(pane);
    if (!findExactPane(panes, hosts, target.hostId, { ...target, tabId: pane.tab.id })) {
      paneClose?.notice('대상 패널이 바뀌었습니다. 목록을 확인하세요.');
      return;
    }
    const token = commandGeneration;
    paneClose?.notice('herdr 명령을 실행하는 중입니다.');
    try {
      const result = await transport.herdrCommand({ ...target, ...requests[command] });
      if (token !== commandGeneration) return;
      if (!result?.pane) {
        const reason = result?.reason;
        paneClose?.notice(reason === 'no_neighbor' ? '그 방향에 패널이 없습니다.' : reason === 'single_tab' ? '탭이 하나뿐입니다.' :
          '명령 결과를 확인하지 못했습니다. 패널 목록을 확인하세요.');
        return;
      }
      // A remote snapshot may lag creation. Only the read is safe to repeat.
      for (let pass = 0; pass < 2; pass++) {
        const fresh = await refreshPanes(true);
        if (token !== commandGeneration) return;
        const next = fresh && result.pane.workspaceId === target.workspaceId &&
          findExactPane(fresh, hosts, target.hostId, result.pane);
        if (next) {
          paneClose?.notice('');
          choosePane(next);
          return;
        }
      }
      paneClose?.notice('이동할 패널을 확인하지 못했습니다. 패널 목록을 확인하세요.');
    } catch (error) {
      if (token === commandGeneration) paneClose?.notice(message(error));
      void refreshPanes(true);
    } finally {
      if (token !== commandGeneration) paneClose?.notice('');
    }
  }, text => paneClose?.notice(text));

  function renderBar() {
    openKeyboard.disabled = !ready;
    const previousScroll = bar.scrollLeft;
    let restoreFocus: HTMLButtonElement | undefined;
    const active = document.activeElement;
    const pendingFocus = active instanceof HTMLElement && (bar.contains(active) || dpadAction.contains(active))
      ? active.dataset.entryId : undefined;
    cancelGestures.forEach(cancel => cancel());
    dpad.close();
    cancelGestures = [];
    refreshButtons = [];
    bar.replaceChildren();
    dpadAction.replaceChildren();
    dpadAction.hidden = true;
    const visible = entries.filter(item => item.type !== 'herdr' || !!transport.herdrCommand);
    const piReply = transport.supportsPiReply && paneProfile(session?.pane.agent) === 'pi' && session?.scroll;
    if (!visible.length && !piReply) {
      const empty = document.createElement('li');
      empty.textContent = '표시할 키가 없습니다.';
      bar.append(empty);
    }
    for (const [index, item] of visible.entries()) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'keycap';
      button.dataset.entryId = item.id;
      const name = item.type === 'dpad' ? (item.label === dpadEntry.label ? '방향키' : `${item.label} (방향키)`) :
        arrowNames.get(item.label) ?? item.label;
      const face = keyFace(item);
      const label = document.createElement('span');
      label.textContent = face.text;
      button.classList.toggle('caption', face.mono);
      button.setAttribute('aria-label', name);
      button.append(label);
      // The key combination, or the reason a key cannot be sent, is the button's
      // description and its hover text rather than a second visible line.
      const description = document.createElement('span');
      description.className = 'visually-hidden';
      description.id = `key-description-${index}`;
      const describe = (text: string) => {
        description.textContent = text;
        if (text && text !== name && text !== item.label) button.setAttribute('aria-describedby', description.id);
        else button.removeAttribute('aria-describedby');
      };
      if (item.type === 'herdr') {
        button.title = 'herdr 명령';
        button.setAttribute('aria-controls', 'herdr-guide');
        refreshButtons.push(() => button.setAttribute('aria-disabled', String(!ready)));
        cancelGestures.push(bindKeyGesture(button, herdr.open));
      } else if (item.type === 'latch') {
        refreshButtons.push(() => {
          button.setAttribute('aria-pressed', String(held.has(item.value)));
          button.setAttribute('aria-disabled', String(!ready));
        });
        cancelGestures.push(bindKeyGesture(button, () => {
          if (!ready) return;
          if (held.has(item.value)) held.delete(item.value);
          else held.add(item.value);
          refreshButtons.forEach(refresh => refresh());
          showNotice();
        }, () => false));
        describe('고정 키. 다음에 누르는 키와 함께 보냅니다.');
        button.title = `${item.label} 고정`;
      } else if (item.type === 'dpad') {
        label.setAttribute('aria-hidden', 'true');
        button.setAttribute('aria-disabled', String(!ready && !dpad.mouseMode));
        button.title = name;
        dpad.configure(profileCorners(paneProfile(session?.pane.agent)));
        dpadAction.append(button);
        dpadAction.hidden = false;
        cancelGestures.push(dpad.install(button));
      } else {
        let resolved = resolve(item);
        const update = () => {
          const next = resolve(item);
          resolved = next;
          const disabled = next.kind === 'disabled';
          button.setAttribute('aria-disabled', String(disabled));
          describe(disabled ? `보낼 수 없음. ${next.reason}` : next.caption);
          button.title = disabled ? next.reason : next.caption;
        };
        refreshButtons.push(update);
        button.addEventListener('focus', () => {
          if (resolved.kind === 'disabled') showNotice(resolved.reason);
        });
        cancelGestures.push(bindKeyGesture(button, () => pressKey(resolved), () => resolved.kind !== 'disabled' && resolved.repeats));
      }
      if (item.type !== 'dpad') {
        const li = document.createElement('li');
        li.append(button, description);
        bar.append(li);
      }
      if (item.id === pendingFocus) restoreFocus = button;
    }
    if (piReply) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'keycap';
      button.dataset.entryId = 'pi-reply';
      button.textContent = '답변 시작';
      button.title = '마지막 답변 시작으로 이동';
      button.setAttribute('aria-label', button.title);
      refreshButtons.push(() => { button.disabled = !ready; });
      cancelGestures.push(bindKeyGesture(button, () => {
        if (ready && session?.scroll === piReply) {
          showNotice();
          piReply.jumpToReply();
        }
      }, () => false));
      const li = document.createElement('li');
      li.append(button);
      bar.append(li);
      if (button.dataset.entryId === pendingFocus) restoreFocus = button;
    }
    refreshButtons.forEach(refresh => refresh());
    updateOverflow();
    bar.scrollLeft = previousScroll;
    restoreFocus?.focus({ preventScroll: true });
  }

  function detach() {
    invalidateCommand();
    cancelReconnect();
    const current = session;
    const release = current?.takeDragRelease?.();
    const canRelease = ready && !current?.finished;
    session = undefined;
    ready = false;
    outputSearch.clear();
    outputSearch.refresh();
    openKeyboard.disabled = true;
    dpad.close();
    cancelGestures.forEach(cancel => cancel());
    held.clear();
    current?.observer?.disconnect();
    current?.events.abort();
    imageAttachment.setTarget();
    const stream = current?.stream;
    if (stream && release && canRelease) {
      // Closing now would discard the queued release. Don't wait indefinitely for an old stream.
      const deadline = setTimeout(() => stream.close(), 300);
      const close = () => { clearTimeout(deadline); stream.close(); };
      void stream.write(release).then(close, close);
    } else stream?.close();
    current?.graphics?.stop();
    current?.terminal.dispose();
    container.replaceChildren();
  }

  async function refreshBindings(current: NonNullable<typeof session>, bindingPath: string): Promise<string> {
    const generation = ++bindingGeneration;
    bindingPending = true;
    bindingError = undefined;
    // Only pi actions depend on these bindings. Keep any active key gestures intact.
    refreshButtons.forEach(refresh => refresh());
    let result: string;
    try {
      const contents = await transport.readKeybindings(current.pane.host.id, bindingPath || undefined);
      if (session !== current || bindingGeneration !== generation) return '';
      bindings = parseKeybindings(contents);
      result = contents === null ? '호스트에 키 설정 파일이 없어 pi 기본값을 씁니다.' : '호스트의 pi 키 설정을 읽었습니다.';
    } catch (error) {
      if (session !== current || bindingGeneration !== generation) return '';
      bindings = new Map();
      result = bindingError = `호스트의 pi 키 설정을 읽지 못했습니다. ${message(error)}`;
    }
    bindingPending = false;
    herdr.describe();
    refreshButtons.forEach(refresh => refresh());
    if (bindingError) showNotice(bindingError);
    return result;
  }

  function enableConnectionAction(label: string, current: NonNullable<typeof session>, takeover = false) {
    connectionAction.disabled = false;
    connectionAction.textContent = label;
    connectionAction.onclick = () => { if (session === current) selectPane(current.pane, { takeover }); };
    connectionAction.hidden = false;
  }

  function endSession(current: NonNullable<typeof session>, reason: StreamEnd) {
    if (session !== current || current.finished) return;
    if (hidden && hideDeadline !== undefined && Date.now() >= hideDeadline && isTransientEnd(reason)) {
      // On thaw, a transport error may run before the expired timer or visibility event.
      suspendAttach();
      return;
    }
    invalidateCommand();
    current.finished = true;
    syncGraphics();
    ready = false;
    outputSearch.refresh();
    current.scroll?.close();
    current.cancelPaste?.();
    imageAttachment.setTarget(current.stream);
    held.clear();
    enableConnectionAction('다시 연결', current);
    switch (reason.kind) {
      case 'normal': setStatus('연결 종료'); break;
      case 'takeover':
        setStatus('다른 클라이언트가 연결을 가져갔습니다.');
        enableConnectionAction('다시 가져오기', current, true);
        break;
      case 'flow-control': void scheduleReconnect(current, reason); break;
      case 'pty-exit': setStatus(reason.exitCode === undefined ? '터미널 종료' : `터미널 종료 (${reason.exitCode})`); break;
      case 'error':
        if (reason.error instanceof GatewayError && reason.error.code === 'attach_busy') {
          setStatus(message(reason.error));
          enableConnectionAction('연결 가져오기', current, true);
        } else if (reason.error instanceof GatewayError && /^(machine_|unknown_host$)/u.test(reason.error.code)) {
          setStatus(message(reason.error));
          if (reason.error.code === 'unknown_host') {
            herdr.invalidate();
            connectionAction.hidden = true;
          }
          void refreshPanes();
        } else if (isTransientEnd(reason)) {
          void scheduleReconnect(current, reason);
        } else {
          setStatus(message(reason.error));
          if (reason.error instanceof GatewayError && (reason.error.code === 'unauthenticated' || isAccessDenied(reason.error))) {
            herdr.invalidate();
            connectionAction.hidden = true;
            void options.checkAccess?.().catch(() => {});
          }
        }
        break;
    }
    renderBar();
  }

  async function consume(current: NonNullable<typeof session>, stream: Stream) {
    try {
      for await (const chunk of stream.output) {
        if (session !== current) return;
        // @zerodice0/ghostty-web 0.4.0-beardr.3 parses bytes in WASM synchronously in write().
        // Its optional callback waits for animation frames, which pause in hidden tabs.
        if (chunk.data.byteLength) {
          current.terminal.write(chunk.data);
          current.checkSelection?.();
          current.scroll?.rendered();
        }
        stream.ack(chunk.offset);
        if (chunk.snapshotRole === 'observer' && !ready && !current.finished && !options.demo) {
          current.attempt = 0;
          current.connected = true;
          syncGraphics();
          setStatus('보기 중 · 입력권 대기');
          enableConnectionAction('연결 가져오기', current, true);
        }
      }
    } catch (error) {
      endSession(current, { kind: 'error', error });
      stream.close();
    }
  }

  function selectPane(pane: PaneInfo, { takeover = false, attempt = 0, graphicsViewer, focus }: {
    takeover?: boolean; attempt?: number; graphicsViewer?: GraphicsViewer; focus?: false;
  } = {}) {
    if (session && paneKey(session.pane) === paneKey(pane) && !session.finished && !takeover) return;
    discardComposition();
    detach();
    connectionAction.hidden = !attempt;
    connectionAction.disabled = Boolean(attempt);
    showNotice();
    if (attempt) setStatus(reconnecting, false, attempt);
    else setStatus('연결 중');
    dimensions.textContent = '';
    bar.scrollLeft = 0;
    renderHeading(pane);
    for (const [target, button] of paneButtons) button.setAttribute('aria-current', String(target === paneKey(pane)));
    const profile = paneProfile(pane.agent);
    byId('profile').textContent = profileNames[profile];
    entries = profileEntries(profile);
    showStorageNotice(profile);
    bindings = new Map();
    bindingError = undefined;
    bindingPending = profile === 'pi';
    const terminal = new Terminal({
      ghostty, fontFamily, fontSize: preferences.fontSize, lineHeight: 1.2, minimumContrastRatio: 4.5, cursorBlink: false,
      theme: {
        background: '#101a21', foreground: '#eff5ed', cursor: '#91ddcb',
        black: '#778693', red: '#e28082', green: '#9bbe8c', yellow: '#cba96f',
        blue: '#82aad5', magenta: '#b79aca', cyan: '#81bdb8', white: '#c7d0ca',
        brightBlack: '#9aa9ad', brightRed: '#f7a1a1', brightGreen: '#b9dba2', brightYellow: '#e8cb8a',
        brightBlue: '#a2c7f1', brightMagenta: '#d3b5e7', brightCyan: '#91ddcb', brightWhite: '#eff5ed',
      },
    });
    const fit = new FitAddon();
    const current: NonNullable<typeof session> = { pane, terminal, events: new AbortController(), attempt, graphicsViewer };
    session = current;
    outputSearch.refresh();
    void herdr.load();
    agentPicker.update(panes, hosts, pane);
    attention.update(panes, hosts, pane);
    shortcuts.selected(pane);
    shortcuts.update(panes, hosts, pane);
    try {
      terminal.loadAddon(fit);
      terminal.open(container);
      // Soft keyboards can edit the terminal textarea without producing a keydown.
      for (const type of ['pointerdown', 'keydown', 'beforeinput']) {
        container.addEventListener(type, event => {
          if (event.isTrusted) reclaimGraphics();
        }, { capture: true, signal: current.events.signal });
      }
      const input = container.querySelector('textarea');
      input?.setAttribute('aria-label', `${displayText(pane.label, 80) || pane.paneId} 터미널 입력`);
      const focusKeyboard = current.focusKeyboard = bindTerminalKeyboard(terminal, container, input, current.events.signal);
      const canvas = container.querySelector('canvas');
      const selection = canvas && createTerminalSelection(terminal, canvas, container, terminalCopy, current.events.signal,
        () => showNotice('선택한 텍스트를 복사하지 못했습니다. 클립보드 권한을 확인하세요.'));
      current.checkSelection = selection?.checkOutput;
      terminalBottom.addEventListener('click', () => selection?.clear(), { signal: current.events.signal });
      const pinching = canvas ? bindTerminalPinch(container, canvas, () => preferences.fontSize,
        size => {
          if (session !== current) return;
          if ((size === undefined || size === preferences.fontSize) && gridReadout.dataset.mode === 'pinch') {
            window.clearTimeout(readoutTimer);
            gridReadout.classList.remove('show');
          }
          changeFontSize(size);
        }, current.events.signal, {
          onPinchStart: () => { selection?.clear(); current.scroll?.reset(); },
          preview: size => flashReadout('pinch', size),
        }) : () => false;
      const fitTerminal = () => {
        selection?.clear();
        if (terminal.options.fontSize !== preferences.fontSize) terminal.options.fontSize = preferences.fontSize;
        // Measure once at the final size; Terminal ignores an unchanged grid.
        const size = fit.proposeDimensions();
        if (size) terminal.resize(size.cols, size.rows);
        current.graphics?.refresh();
      };
      current.fitToContainer = () => {
        if (!pinching() && !viewportSettling()) fitTerminal();
      };
      fitTerminal();
      const stream = current.stream = transport.attach(pane.host.id, pane.terminalId, terminal.cols, terminal.rows, { takeover, focus });
      const grid = () => ({ rect: (canvas ?? container).getBoundingClientRect(), cols: terminal.cols, rows: terminal.rows });
      if (stream.scroll) current.scroll = bindTerminalScroll(container, terminalBottom, {
        grid,
        active: () => session === current && ready,
        pinching, send: stream.scroll, signal: current.events.signal,
        reportError: error => {
          showNotice(`터미널을 스크롤하지 못했습니다. ${message(error)}`);
          // Revealing or clearing a scroll failure must not resize the grid on retry.
          notice.classList.add('scroll-error');
        },
        focusInput: () => terminal.focus(),
      });
      if (canvas && selection) {
        const linkListeners = { signal: current.events.signal };
        let pendingLink: string | undefined;
        let copyAttempt = 0;
        let copyResetTimer: number | undefined;
        function resetLinkCopy() {
          window.clearTimeout(copyResetTimer);
          terminalLinkCopy.textContent = '주소 복사';
          terminalLinkCopyStatus.textContent = '';
          terminalLinkCopyStatus.classList.add('visually-hidden');
          const selected = window.getSelection();
          if (selected && terminalLinkUrl.contains(selected.anchorNode) && terminalLinkUrl.contains(selected.focusNode)) {
            selected.removeAllRanges();
          }
        }
        function closeLinkDialog() {
          pendingLink = undefined;
          copyAttempt++;
          resetLinkCopy();
          terminalLinkDialog.close();
          if (session === current && !linkListeners.signal.aborted) terminal.focus();
        }
        terminalLinkDialog.addEventListener('cancel', event => {
          event.preventDefault();
          closeLinkDialog();
        }, linkListeners);
        terminalLinkDialog.addEventListener('submit', event => {
          event.preventDefault();
          const link = pendingLink;
          closeLinkDialog();
          if (link && event.submitter instanceof HTMLButtonElement && event.submitter.value === 'open') openTerminalLink(link, current.pane.host.id, showNotice);
        }, linkListeners);
        terminalLinkCopy.addEventListener('click', async () => {
          const link = pendingLink;
          if (!link || !terminalLinkDialog.open) return;
          const attempt = ++copyAttempt;
          resetLinkCopy();
          let copied = false;
          try {
            if (navigator.clipboard) {
              await navigator.clipboard.writeText(link);
              copied = true;
            }
          } catch { /* Select the displayed address when clipboard access is denied. */ }
          // The dialog can close or another copy can start while permission is pending.
          if (attempt !== copyAttempt) return;
          if (copied) {
            terminalLinkCopy.textContent = '복사됨';
            terminalLinkCopyStatus.textContent = '주소를 복사했습니다.';
            copyResetTimer = window.setTimeout(resetLinkCopy, 1800);
          } else {
            window.getSelection()?.selectAllChildren(terminalLinkUrl);
            terminalLinkCopyStatus.classList.remove('visually-hidden');
            terminalLinkCopyStatus.textContent = '자동으로 복사하지 못했습니다. 주소를 직접 복사하세요.';
          }
        }, linkListeners);
        linkListeners.signal.addEventListener('abort', () => {
          if (terminalLinkDialog.open) closeLinkDialog();
        }, { once: true });
        const openLink = (hit: LinkHit) => {
          if (terminalLinkDialog.open) return;
          if (!hit.confirmHost) { openTerminalLink(hit.link, current.pane.host.id, showNotice); return; }
          pendingLink = hit.link;
          byId('terminal-link-host').textContent = hit.confirmHost;
          terminalLinkUrl.textContent = hit.link;
          discardComposition();
          // Native dialogs restore the previously focused editor on close.
          // Disarm the mobile keyboard even if that editor was already focused.
          if (input?.hasAttribute('inputmode')) input.inputMode = 'none';
          terminalLinkDialog.showModal();
        };
        const touchReady = () => session === current && ready && !pinching();
        const hostAtBottom = () => current.scroll?.atBottom();
        current.takeDragRelease = bindTerminalTouch(container, canvas, current.events.signal, terminalLinkHit(terminal, canvas), openLink, selection, {
          hit: point => touchReady() && (hostAtBottom() ?? true) &&
            keyboardTargetHit(terminal, canvas, point, paneProfile(current.pane.agent) === 'pi'),
          open: focusKeyboard,
        }, dpad, {
          grid,
          enabled: () => dpad.mouseMode,
          available: () => canReportTouch(touchReady() && !terminalLinkDialog.open,
            hostAtBottom() === true && terminal.getViewportY() === 0, !!options.demo),
          stopScroll: () => current.scroll?.reset(),
          send(data, first) {
            // Ghostty emits the commit synchronously into the same input queue.
            if (first) terminal.commitComposition();
            void send({ kind: 'raw', value: data }, current);
          },
        });
      }
      syncGraphics();
      imageAttachment.setTarget(stream);
      let pasting = false;
      current.cancelPaste = bindTerminalPaste(container, {
        hasBracketedPaste: () => terminal.hasBracketedPaste(),
        commitComposition: () => terminal.commitComposition(),
        paste: data => {
          // Commit before marking the paste so the pending syllable is plain text.
          terminal.commitComposition();
          // Ghostty emits onData synchronously from paste(). Keep it on the same input FIFO.
          pasting = true;
          try { terminal.paste(data); } finally { pasting = false; }
        },
      }, pasteDialog, () => session === current && ready,
        () => showNotice('붙여넣을 텍스트가 32 KiB를 넘어 보내지 않았습니다. 나눠서 붙여넣으세요.'),
        file => { void imageAttachment.upload(file, stream); }, current.events.signal);
      const updateSize = ({ cols, rows }: { cols: number; rows: number }) => {
        dimensions.textContent = `${cols}×${rows}`;
        if (!current.finished) stream.resize(cols, rows);
      };
      dimensions.textContent = `${terminal.cols}×${terminal.rows}`;
      terminal.onResize(updateSize);
      // Leave latches armed during IME, but never apply them to a provisional edit or commit.
      let softInput: InputEvent | undefined;
      const clearSoftInput = () => { softInput = undefined; };
      input?.addEventListener('compositionstart', clearSoftInput, true);
      input?.addEventListener('compositionend', clearSoftInput, true);
      input?.addEventListener('blur', clearSoftInput, true);
      input?.addEventListener('beforeinput', event => {
        softInput = !terminal.isComposing && !event.isComposing && ['insertText', 'insertLineBreak', 'insertParagraph',
          'deleteContentBackward', 'deleteContentForward'].includes(event.inputType) ? event : undefined;
        queueMicrotask(() => { if (softInput === event) softInput = undefined; });
      }, true);
      terminal.onData(data => {
        const chord = !pasting && softInput && chordFromData(data, held);
        softInput = undefined;
        // A web paste always carries a wrapper as a message marker. Herdr, not the
        // outer renderer, decides whether to write those delimiters into the pane.
        if (pasting && !options.demo && !terminal.hasBracketedPaste()) data = `\x1b[200~${data}\x1b[201~`;
        void send(chord ? resolveChord(chord) : { kind: 'raw', value: data }, current);
      });
      terminal.attachCustomKeyEventHandler(event => {
        if (session !== current || !ready || terminal.isComposing || event.isComposing || event.keyCode === 229) return false;
        if (herdr.keydown(event)) return true;
        const text = physicalOptionText(event, held, isMacOS);
        if (text !== null) {
          // Ghostty would encode the Alt modifier instead of sending the typed text.
          void send({ kind: 'raw', value: text }, current);
          return true;
        }
        const chord = physicalChord(event, held);
        if (!chord) return false;
        void send(resolveChord(chord), current);
        return true;
      });
      current.observer = new ResizeObserver(current.fitToContainer);
      current.observer.observe(container);
      renderBar();
      void stream.inputReady.then(allowed => {
        if (!allowed || session !== current || current.finished) return;
        ready = true;
        outputSearch.refresh();
        current.scroll?.readPosition();
        current.attempt = 0;
        current.connected = true;
        syncGraphics();
        void checkBuild();
        imageAttachment.setTarget(stream, true);
        setStatus(options.demo ? '재생 중' : '연결됨', true);
        connectionAction.hidden = true;
        renderBar();
      });
      void stream.ended.then(reason => endSession(current, reason));
      void consume(current, stream);
      if (profile === 'pi') void refreshBindings(current, readPath(pane.host.id));
    } catch (error) {
      detach();
      connectionAction.hidden = true;
      setStatus(`연결 오류: ${message(error)}`);
      renderBar();
    }
  }

  function groups<T extends NamedId>(items: PaneInfo[], key: (pane: PaneInfo) => T) {
    const result = new Map<string, { name: T; items: PaneInfo[] }>();
    for (const pane of items) {
      const name = key(pane);
      const existing = result.get(name.id);
      if (existing) existing.items.push(pane);
      else result.set(name.id, { name, items: [pane] });
    }
    return result.values();
  }

  const hostState: Record<HostStatus['status'], string> = {
    local: '', local_unavailable: '로컬 herdr에 연결할 수 없음', connecting: '연결 중', connected: '연결됨', unavailable: '연결 불가',
    auth_required: 'SSH 인증 필요', host_key_error: 'SSH 호스트 키 확인 필요',
    ssh_unsupported: 'OpenSSH 8.7 이상 필요', herdr_missing: '원격 herdr를 찾을 수 없음',
    target_changed: 'SSH 대상 변경 확인 필요', incompatible: '호환되지 않음',
  };
  let treeVersion = '';
  function worktreeDetail(label: string, worktree: boolean, cls: string) {
    const detail = span(cls, label);
    if (worktree) {
      const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      svg.setAttribute('viewBox', '0 0 16 16');
      svg.setAttribute('aria-hidden', 'true');
      const path = document.createElementNS(svg.namespaceURI, 'path');
      path.setAttribute('d', 'M4.5 5.1v5.8m7-3.8c0 2.5-2.2 3-5.6 4');
      svg.append(path);
      for (const [x, y] of [[4.5, 3.5], [4.5, 12.5], [11.5, 5.5]]) {
        const dot = document.createElementNS(svg.namespaceURI, 'circle');
        dot.setAttribute('cx', String(x));
        dot.setAttribute('cy', String(y));
        dot.setAttribute('r', '1.6');
        svg.append(dot);
      }
      detail.prepend(svg);
    }
    return detail;
  }
  // State and summary describe the button without becoming part of its name.
  function paneChoice(pane: PaneInfo, disabledReasonId: string | undefined, selected: string | undefined, depth: number, merged?: string, worktree = false) {
    const li = document.createElement('li');
    const button = document.createElement('button');
    const key = paneKey(pane);
    const state = agentStatus(pane.agentStatus);
    const summary = displayText(pane.summary);
    const ids = paneIds++;
    const label = displayText(pane.label, 80) || pane.paneId;
    const terminal = !pane.agent && !pane.agentName && !state ? terminalRowName(pane) : undefined;
    const name = span('choice-name', merged ?? terminal?.name ?? label);
    name.id = `pane-name-${ids}`;
    const terminalName = terminal ? span('visually-hidden', '터미널') : undefined;
    if (terminalName) terminalName.id = `pane-kind-${ids}`;
    const stateName = state ? span('visually-hidden', statusNames[state]) : undefined;
    const subtitle = summary || (terminal ? '셸' : displayText(pane.agent, 48));
    const detailLine = merged ? [terminal?.name ?? label, subtitle].filter(Boolean).join(' · ') : subtitle;
    const summaryLine = detailLine ? worktreeDetail(detailLine, worktree, 'choice-summary') : undefined;
    const line = document.createElement('span');
    line.className = 'choice-line';
    line.append(glyph(terminal ? 'terminal' : state), name, ...terminalName ? [terminalName] : [], ...stateName ? [stateName] : []);
    if (terminal) button.title = terminal.title;
    else if (state) button.title = statusNames[state];
    button.append(line, ...summaryLine ? [summaryLine] : []);
    const details = [stateName, summaryLine].filter(node => node !== undefined);
    details.forEach((detail, index) => { detail.id = `pane-detail-${ids}-${index}`; });
    button.type = 'button';
    button.className = 'pane-choice';
    treeDepth(button, depth);
    button.dataset.state = state ?? 'none';
    button.dataset.paneId = pane.paneId;
    button.setAttribute('aria-labelledby', terminalName ? `${name.id} ${terminalName.id}` : name.id);
    const descriptionIds = [...disabledReasonId ? [disabledReasonId] : [], ...details.map(detail => detail.id)];
    button.disabled = disabledReasonId !== undefined;
    button.setAttribute('aria-current', String(selected === key));
    button.addEventListener('pointerdown', keepCompositionFocused);
    if (paneClose && (transport.closeTarget || transport.herdrCommand) && !button.disabled) {
      button.classList.add('pane-choice-closable');
      descriptionIds.push('pane-close-help');
      button.setAttribute('aria-keyshortcuts', 'Shift+F10');
      bindPaneCloseGesture(button, () => paneClose.open(pane, button, true));
    }
    if (descriptionIds.length) button.setAttribute('aria-describedby', descriptionIds.join(' '));
    button.addEventListener('click', () => choosePane(pane));
    // The attached pane is already on screen; an unavailable host cannot be read.
    if (transport.readPanePreview && !button.disabled && selected !== key) {
      treePreviews.add(button, { hostId: pane.host.id, paneId: pane.paneId, terminalId: pane.terminalId }, 2);
    }
    paneButtons.set(key, button);
    li.append(button);
    return li;
  }
  function treeDepth(row: HTMLElement, depth: number) {
    if (!depth) return;
    row.dataset.depth = String(depth);
    row.style.setProperty('--tree-depth', String(depth));
  }
  let paneIds = 0;
  function renderPanes() {
    // Ignore refresh timestamps so an unchanged tree retains focus and scroll.
    const version = JSON.stringify([Boolean(transport.closeTarget), Boolean(transport.herdrCommand), Boolean(transport.readPanePreview), panes, hosts?.map(({ id, label, status, stale }) => [id, label, status, stale])]);
    if (version === treeVersion) return;
    treeVersion = version;
    const focused = [...paneButtons].find(([, button]) => button === document.activeElement)?.[0];
    const selected = session && paneKey(session.pane);
    const tree = document.createElement('ul');
    tree.className = 'tree';
    const listed = new Map([...groups(panes, pane => pane.host)].map(host => [host.name.id, host]));
    // On lookup failure, pane data alone cannot confirm which remote hosts remain allowed.
    const local = listed.get('local');
    const entries = hosts ?? (local ? [{ ...local.name, status: 'local' as const, stale: false }] : []);
    paneHostNotice.hidden = !transport.listHosts || hosts !== undefined;
    paneHostNotice.textContent = paneHostNotice.hidden ? '' : '머신 목록을 확인하지 못해 원격 pane을 표시하지 않습니다.';
    paneButtons.clear();
    treePreviews.clear();
    for (const machine of entries) {
      const section = document.createElement('li');
      section.className = 'host';
      const head = document.createElement('div');
      head.className = 'host-row';
      head.append(span('host-name', displayText(machine.label, 80) || machine.id));
      const enabled = hostAllowsPane(machine.id, hosts);
      section.toggleAttribute('data-unavailable', !enabled);
      const state = [hostState[machine.status], machine.stale ? '이전 목록' : ''].filter(Boolean).join(' · ');
      const stateId = `pane-host-state-${paneIds++}`;
      if (state || !enabled) {
        const description = span('host-state', state || '연결할 수 없음');
        description.id = stateId;
        head.append(description);
      }
      const disabledReasonId = enabled ? undefined : stateId;
      const spaces = document.createElement('ul');
      section.append(head, spaces);
      tree.append(section);
      let parentSpace: HTMLLIElement | undefined;
      let worktrees: HTMLUListElement | undefined;
      for (const workspace of workspaceRows(listed.get(machine.id)?.items ?? [])) {
        const space = document.createElement('li');
        space.className = 'space';
        if (workspace.indented && parentSpace) {
          if (!worktrees) {
            worktrees = document.createElement('ul');
            worktrees.className = 'worktrees';
            parentSpace.append(worktrees);
          }
          space.classList.add('worktree');
          worktrees.append(space);
        } else {
          parentSpace = space;
          worktrees = undefined;
          spaces.append(space);
        }
        const depth = Number(workspace.indented);
        const isWorktree = workspace.name.worktree?.isLinkedWorktree === true;
        const label = workspaceName(workspace.name);
        const base = workspace.items[0];
        if (base && transport.herdrCommand && paneClose) {
          const add = document.createElement('button');
          add.type = 'button';
          add.className = 'new-tab';
          add.textContent = '＋';
          add.title = `${label} 새 탭`;
          add.setAttribute('aria-label', add.title);
          add.disabled = disabledReasonId !== undefined;
          add.addEventListener('pointerdown', keepCompositionFocused);
          add.onclick = () => { void runHerdr(base, 'new-tab'); };
          space.append(add);
        }
        const lone = workspace.items.length === 1 ? workspace.items[0] : undefined;
        if (lone) {
          space.append(...paneChoice(lone, disabledReasonId, selected, depth, label, isWorktree).childNodes);
          continue;
        }
        const tabs = [...groups(workspace.items, pane => pane.tab)];
        const row = document.createElement('div');
        row.className = 'space-row';
        treeDepth(row, depth);
        row.append(span('ws-label', label), worktreeDetail(tabs.length
          ? `탭 ${tabs.length}개 · pane ${workspace.items.length}개` : '열 수 있는 pane 없음', isWorktree, 'space-meta'));
        space.append(row);
        if (!tabs.length) continue;
        const list = document.createElement('ul');
        space.append(list);
        const showTabs = tabs.length > 1;
        for (const [index, tab] of tabs.entries()) {
          const item = document.createElement('li');
          item.className = 'tab';
          const choices = document.createElement('ul');
          if (showTabs) {
            const caption = span('tab-row', tabName(tab.name) ?? `탭 ${tab.name.number ?? index + 1}`);
            treeDepth(caption, depth + 1);
            item.append(caption);
          }
          for (const pane of tab.items) choices.append(paneChoice(pane, disabledReasonId, selected, depth + (showTabs ? 2 : 1)));
          item.append(choices);
          list.append(item);
        }
      }
    }
    paneList.replaceChildren(tree);
    if (focused) {
      const prior = paneButtons.get(focused);
      const current = selected ? paneButtons.get(selected) : undefined;
      (prior && !prior.disabled ? prior : current && !current.disabled ? current : sidebarFallback())?.focus({ preventScroll: true });
    }
  }
  let refreshGeneration = 0;
  let refreshing = false;
  let refreshTimer: number | undefined;
  let refreshInterval = 0;
  function scheduleRefresh() {
    const hasRemote = hosts?.some(host => host.id !== 'local');
    const interval = hidden ? 0 : hasRemote ? 5000 : 10000;
    if (interval === refreshInterval) return;
    window.clearInterval(refreshTimer);
    refreshInterval = interval;
    if (interval) refreshTimer = window.setInterval(() => { void refreshPanes(); }, interval);
  }
  async function refreshPanes(force = false) {
    if (!force && (refreshing || hidden)) return;
    refreshing = true;
    const generation = ++refreshGeneration;
    try {
      const { panes: nextPanes, hosts: nextHosts } = await readPaneCatalog(transport, options.checkAccess, true);
      if (generation !== refreshGeneration) return;
      const hostId = session?.pane.host.id;
      if (hostId && hostAllowsPane(hostId, hosts) && !hostAllowsPane(hostId, nextHosts)) herdr.invalidate();
      panes = nextPanes ?? panes;
      hosts = nextHosts;
      renderPanes();
      agentPicker.update(panes, hosts, session?.pane);
      attention.update(panes, hosts, session?.pane);
      const current = session;
      const fresh = current && panes.find(pane => paneKey(pane) === paneKey(current.pane));
      if (current && fresh) {
        current.pane = fresh;
        renderHeading(fresh);
      }
      shortcuts.update(panes, hosts, fresh ?? current?.pane);
      scheduleRefresh();
      if (!hidden) {
        if (pendingPush) applyPush();
        const restored = deferred?.take(nextPanes ?? [], hosts, performance.now());
        if (restored) selectPane(restored, { focus: false });
      }
      return nextPanes;
    } finally { if (generation === refreshGeneration) refreshing = false; }
  }
  scheduleRefresh();
  document.addEventListener('visibilitychange', () => {
    scheduleRefresh();
    void refreshPanes();
  });
  function editProfile(profile: Profile) {
    const hostId = session?.pane.host.id;
    dpad.close();
    cancelGestures.forEach(cancel => cancel());
    openEditor({ profile, supportsHerdr: !!transport.herdrCommand, trigger: settingsEdit, items: profileEntries(profile), corners: profileCorners(profile),
      bindingPath: hostId ? readPath(hostId) : '', save(items, corners) {
        let stored = true;
        let recovered = false;
        if (items) {
          memory.set(profile, items);
          stored = saveEntries(storage, profile, items);
          recovered = stored && damagedProfiles.delete(profile);
        }
        if (corners) {
          cornerMemory.set(profile, corners);
          stored = saveDpadCorners(storage, profile, corners) && stored;
        }
        if (session && paneProfile(session.pane.agent) === profile) {
          if (recovered) {
            storageNotice.hidden = false;
            storageNotice.textContent = '읽을 수 없던 키 바 원본을 따로 보관했습니다.';
          }
          if (items) {
            entries = items;
            for (const mod of held) if (!items.some(item => item.type === 'latch' && item.value === mod)) held.delete(mod);
          }
          renderBar();
          showNotice();
        }
        return stored;
    }, refresh: hostId ? async bindingPath => {
      paths.set(hostId, bindingPath);
      let saved = false;
      try { storage?.setItem(pathKey(hostId), bindingPath); saved = Boolean(storage); } catch { /* Keep it in memory. */ }
      let refreshed: string;
      if (session?.pane.host.id === hostId && paneProfile(session.pane.agent) === 'pi') {
        showNotice();
        refreshed = await refreshBindings(session, bindingPath);
      } else {
        try {
          const contents = await transport.readKeybindings(hostId, bindingPath || undefined);
          refreshed = contents === null ? '호스트에 키 설정 파일이 없어 pi 기본값을 씁니다.' : '호스트의 pi 키 설정을 읽었습니다.';
        } catch (error) {
          refreshed = `호스트의 pi 키 설정을 읽지 못했습니다. ${message(error)}`;
        }
      }
      return saved ? refreshed : `${refreshed} 경로는 이 페이지에서만 유지됩니다.`;
    } : undefined });
  }
  settingsEdit.addEventListener('click', () => editProfile(settingsProfile.value as Profile));
  window.addEventListener('blur', () => {
    herdr.cancel();
    dpad.cancel();
    cancelGestures.forEach(cancel => cancel());
  });
  function choosePane(pane: PaneInfo) {
    if (!hostAllowsPane(pane.host.id, hosts)) return;
    const selected = panes.find(candidate => paneKey(candidate) === paneKey(pane));
    if (!selected) return;
    invalidateCommand();
    pendingPush = undefined;
    deferred?.cancel();
    rememberPane(lastPaneStorage, selected);
    if (session && paneKey(session.pane) === paneKey(selected) && !session.finished) session.stream?.focusPane?.();
    else selectPane(selected);
    sidebar.closeDrawer();
  }
  const chips = byId('pane-chips');
  const recent = byId('recent-panes');
  const heading = byId<HTMLButtonElement>('pane-toggle');
  const openAgentPicker = byId<HTMLButtonElement>('open-agent-picker');
  for (const list of [chips, recent]) list.addEventListener('pointerdown', event => {
    if (event.target instanceof Element && event.target.closest('button')) keepCompositionFocused(event);
  });
  heading.addEventListener('pointerdown', keepCompositionFocused);
  openAgentPicker.addEventListener('pointerdown', keepCompositionFocused);
  function sidebarFallback() {
    if (byId<HTMLDialogElement>('pane-drawer').open) return byId('close-drawer');
    return matchMedia('(min-width: 1024px)').matches ? openAgentPicker : byId('pane-menu');
  }
  const paneClose = !options.demo ? createPaneClose({
    getPanes: () => panes.filter(pane => hostAllowsPane(pane.host.id, hosts)),
    canClose: () => !!transport.closeTarget,
    canAdd: () => !!transport.herdrCommand,
    add: (pane, command) => { void runHerdr(pane, command); },
    beforeOpen: () => { invalidateCommand(); discardComposition(); },
    getPrograms: target => transport.closePrograms?.(target),
    restoreFocus(trigger) {
      (trigger.isConnected ? trigger : sidebarFallback()).focus({ preventScroll: true });
    },
    async close(target: CloseTarget) {
      if (!transport.closeTarget) throw new Error('이 게이트웨이는 pane과 탭 닫기를 지원하지 않습니다.');
      try { await transport.closeTarget(target); }
      catch (error) {
        void refreshPanes(true);
        throw error;
      }
      // Invalidate any poll started before the close. Remove confirmed targets immediately,
      // even when a remote list or the follow-up HTTP request is temporarily unavailable.
      refreshGeneration++;
      const terminals = new Set(target.kind === 'pane' ? [target.terminalId] : target.terminalIds);
      const removed = (pane: PaneInfo) => pane.host.id === target.hostId && terminals.has(pane.terminalId);
      panes = panes.filter(pane => !removed(pane));
      if (suspended && removed(suspended.pane)) suspended = undefined;
      const current = session?.pane;
      if (current && removed(current)) {
        const next = replacementPane(current, panes, hosts);
        if (next) {
          rememberPane(lastPaneStorage, next);
          selectPane(next);
        } else {
          detach();
          connectionAction.hidden = true;
          title.hidden = true;
          path.replaceChildren();
          byId('pane-state').replaceChildren();
          terminalLabel.textContent = dimensions.textContent = paneStatus.textContent = '';
          setStatus('선택할 pane이 없습니다.');
          renderBar();
        }
      }
      const hadChipFocus = chips.contains(document.activeElement);
      renderPanes();
      agentPicker.update(panes, hosts, session?.pane);
      attention.update(panes, hosts, session?.pane);
      shortcuts.update(panes, hosts, session?.pane);
      if (hadChipFocus && chips.hidden) sidebarFallback().focus({ preventScroll: true });
      void refreshPanes(true);
    },
  }) : undefined;
  const shortcuts = createPaneShortcuts(chips, recent, choosePane,
    paneClose ? { enabled: () => Boolean(transport.closeTarget), open: (pane, trigger) => { paneClose.open(pane, trigger, false); } } : undefined);
  bindPaneHeadingGesture(heading, shortcuts);
  const agentPicker = createAgentPicker(openAgentPicker, {
    choose: choosePane,
    beforeOpen: () => { invalidateCommand(); discardComposition(); },
    refresh: () => { void refreshPanes(); },
    previews,
  });
  const attentionNext = byId<HTMLButtonElement>('attention-next');
  const attentionBack = byId<HTMLButtonElement>('attention-back');
  for (const button of [attentionNext, attentionBack]) button.addEventListener('pointerdown', keepCompositionFocused);
  const attention = createAttentionReturn(attentionNext, attentionBack, choosePane);
  renderPanes();
  agentPicker.update(panes, hosts);
  attention.update(panes, hosts);
  function pushedPane() {
    return findSelectablePane(panes, hosts, pendingPush);
  }
  function applyPush() {
    const pane = pushedPane();
    pendingPush = undefined;
    if (pane) choosePane(pane);
  }
  const { pane: firstPane, fromPush, deferred } = initialPane(panes, hosts, lastPaneStorage, pendingPush, startedAt);
  if (firstPane) {
    if (fromPush) {
      pendingPush = undefined;
      rememberPane(lastPaneStorage, firstPane);
    }
    selectPane(firstPane, { focus: options.automaticReload && !fromPush ? false : undefined });
  } else setStatus('선택할 pane이 없습니다.');
  if (hidden) hideTab();
  const openMachines = options.demo ? undefined : bindMachineSettings();
  const sidebar = bindSidebar({
    onTriggerPointerDown: keepCompositionFocused,
    beforeViewOpen: () => {
      invalidateCommand();
      dpad.close();
      cancelGestures.forEach(cancel => cancel());
      discardComposition();
    },
    onDrawerOpen: () => { void refreshPanes(); },
    onSettingsOpen: () => {
      herdr.describe();
      settingsProfile.value = paneProfile(session?.pane.agent);
      openMachines?.();
      options.onSettingsOpen?.();
    },
  });
  selectFromPush = () => {
    if (!pendingPush || hidden) return;
    if (pushedPane()) applyPush();
    else void refreshPanes();
  };
  selectFromPush();
}

export function showStartupError(error: unknown) {
  setStatus(`불러오기 실패: ${message(error)}`);
}
