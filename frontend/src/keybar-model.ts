import { directions, type Direction } from './dpad-gesture.ts';
import { type Latch, type ResolvedKey, chordCaption, modifiers, parseChord, resolveChord } from './keys.ts';
import type { HostPlatform } from './transport.ts';

export const profileNames = { pi: 'pi', claude: 'Claude Code', codex: 'Codex', shell: '셸과 기타' } as const;
export type Profile = keyof typeof profileNames;
export type KeyEntry = { id: string; label: string } & (
  { type: 'key'; value: string } | { type: 'action'; value: string } | { type: 'latch'; value: Latch } |
  { type: 'dpad'; value: 'dpad' } | { type: 'herdr'; value: 'menu' });
export type SendableEntry = Extract<KeyEntry, { type: 'key' | 'action' }>;
export type Keybindings = ReadonlyMap<string, string | readonly string[]>;

const entry = (type: 'key' | 'action', value: string, label: string): SendableEntry => ({ id: value, type, value, label });
const key = (value: string, label: string) => entry('key', value, label);
const action = (value: string, label: string) => entry('action', value, label);
export const directionKey = (direction: Direction) => key(direction, directions[direction].glyph);
export const specialKey = (value: string) => key(value, chordCaption({ key: value, mods: [] }));
export const specialKeys = [
  ['기본 및 편집', ['esc', 'tab', 'enter', 'backspace', 'delete', 'insert', 'space', 'plus', 'clear']],
  ['이동', ['dpad', 'up', 'down', 'left', 'right', 'home', 'end', 'pageup', 'pagedown']],
  ['기능 키', Array.from({ length: 12 }, (_, i) => `f${i + 1}`)],
] as const;
const specialLabels = new Map([
  ['up', '↑ 위'], ['down', '↓ 아래'], ['left', '← 왼쪽'], ['right', '→ 오른쪽'],
  ['dpad', '십자키'], ['backspace', 'Backspace'], ['clear', 'Clear (전송 불가)'],
]);
export const specialKeyLabel = (value: string) => specialLabels.get(value) ?? specialKey(value).label;

export const cornerLabels = { nw: '왼쪽 위', ne: '오른쪽 위', sw: '왼쪽 아래' } as const;
export type DpadCorner = keyof typeof cornerLabels;
export type DpadCorners = Record<DpadCorner, string>;
export const defaultDpadCorners: Readonly<DpadCorners> = { nw: 'esc', ne: 'backspace', sw: 'tab' };
const cornerValues = new Set(specialKeys.flatMap(([, values]) => [...values]).filter(value => value !== 'dpad'));

export function isCornerValue(value: unknown): value is string {
  return typeof value === 'string' && (value === '' || cornerValues.has(value));
}
const arrows = (['left', 'down', 'up', 'right'] as const).map(directionKey);
const latches = (['ctrl', 'alt', 'shift'] as const).map((value): KeyEntry =>
  ({ id: `latch-${value}`, label: value[0].toUpperCase() + value.slice(1), type: 'latch', value }));
export const herdrEntry = { id: 'herdr', type: 'herdr', value: 'menu', label: 'herdr' } as const;
export const dpadEntry = { id: 'dpad', type: 'dpad', value: 'dpad', label: '✥' } as const;
const shellStart = [key('esc', 'Esc'), key('tab', 'Tab'), key('ctrl+c', '^C')];
const shell = [...shellStart, ...latches, dpadEntry, key('enter', 'Enter')];
const agentShell = [...shellStart, key('shift+tab', 'Shift+Tab'), ...latches, ...arrows, key('enter', 'Enter')];
const defaults: Record<Profile, readonly KeyEntry[]> = {
  shell,
  claude: agentShell,
  codex: agentShell,
  pi: [key('esc', 'Esc'), action('app.clear', '^C'), action('tui.input.newLine', '줄바꿈'), ...latches, dpadEntry],
};

// First documented pi 1.8.0 key for each action, on Linux/macOS hosts.
export const piDefaults = new Map(Object.entries({
  'tui.editor.cursorUp': 'up', 'tui.editor.cursorDown': 'down',
  'tui.editor.historyPrevious': null, 'tui.editor.historyNext': null,
  'tui.editor.cursorLeft': 'left', 'tui.editor.cursorRight': 'right',
  'tui.editor.cursorWordLeft': 'alt+left', 'tui.editor.cursorWordRight': 'alt+right',
  'tui.editor.cursorLineStart': 'home', 'tui.editor.cursorLineEnd': 'end',
  'tui.editor.jumpForward': 'ctrl+]', 'tui.editor.jumpBackward': 'ctrl+alt+]',
  'tui.editor.pageUp': 'pageUp', 'tui.editor.pageDown': 'pageDown',
  'tui.editor.deleteCharBackward': 'backspace', 'tui.editor.deleteCharForward': 'delete',
  'tui.editor.deleteWordBackward': 'ctrl+w', 'tui.editor.deleteWordForward': 'alt+d',
  'tui.editor.deleteToLineStart': 'ctrl+u', 'tui.editor.deleteToLineEnd': 'ctrl+k',
  'tui.editor.yank': 'ctrl+y', 'tui.editor.yankPop': 'alt+y', 'tui.editor.undo': 'ctrl+-',
  'tui.input.newLine': 'shift+enter', 'tui.input.submit': 'enter', 'tui.input.tab': 'tab', 'tui.input.copy': 'ctrl+c',
  'tui.select.up': 'up', 'tui.select.down': 'down', 'tui.select.pageUp': 'pageUp', 'tui.select.pageDown': 'pageDown',
  'tui.select.confirm': 'enter', 'tui.select.cancel': 'escape',
  'tui.altScreen.pageUp': 'pageUp', 'tui.altScreen.pageDown': 'pageDown',
  'tui.altScreen.halfPageUp': null, 'tui.altScreen.halfPageDown': null, 'tui.altScreen.lineUp': null,
  'tui.altScreen.lineDown': null, 'tui.altScreen.previousPrompt': 'ctrl+shift+up',
  'tui.altScreen.nextPrompt': 'ctrl+shift+down', 'tui.altScreen.search': 'ctrl+shift+f',
  'tui.altScreen.searchNext': 'enter', 'tui.altScreen.searchPrevious': 'shift+enter',
  'tui.altScreen.searchClose': 'escape', 'tui.altScreen.top': 'ctrl+home', 'tui.altScreen.bottom': 'ctrl+end',
  'app.interrupt': 'escape', 'app.clear': 'ctrl+c', 'app.exit': 'ctrl+d', 'app.suspend': 'ctrl+z',
  'app.editor.external': 'ctrl+g', 'app.clipboard.pasteImage': 'ctrl+v',
  'app.session.new': null, 'app.session.tree': null, 'app.session.fork': null, 'app.session.resume': null,
  'app.session.togglePath': 'ctrl+p', 'app.session.toggleSort': 'ctrl+s', 'app.session.toggleNamedFilter': 'ctrl+n',
  'app.session.rename': 'ctrl+r', 'app.session.delete': 'ctrl+d', 'app.session.deleteNoninvasive': 'ctrl+backspace',
  'app.model.select': 'ctrl+l', 'app.model.cycleForward': 'ctrl+p', 'app.model.cycleBackward': 'shift+ctrl+p',
  'app.models.save': 'ctrl+s', 'app.thinking.cycle': 'shift+tab',
  'app.thinking.save': 'ctrl+s', 'app.thinking.toggle': 'ctrl+t', 'app.tools.expand': 'ctrl+o',
  'app.message.copy': 'ctrl+x', 'app.message.followUp': 'alt+enter', 'app.message.dequeue': 'alt+up',
  'app.tree.foldOrUp': 'ctrl+left', 'app.tree.unfoldOrDown': 'ctrl+right', 'app.tree.editLabel': 'shift+l',
  'app.tree.toggleLabelTimestamp': 'shift+t', 'app.tree.filter.default': 'ctrl+d', 'app.tree.filter.noTools': 'ctrl+t',
  'app.tree.filter.userOnly': 'ctrl+u', 'app.tree.filter.labeledOnly': 'ctrl+l', 'app.tree.filter.all': 'ctrl+a',
  'app.tree.filter.cycleForward': 'ctrl+o', 'app.tree.filter.cycleBackward': 'shift+ctrl+o',
  'app.models.enableAll': 'ctrl+a', 'app.models.clearAll': 'ctrl+x', 'app.models.toggleProvider': 'ctrl+p',
  'app.models.reorderUp': 'alt+up', 'app.models.reorderDown': 'alt+down',
}));

export const wslDefaults = new Map(Object.entries({
  'tui.editor.undo': 'alt+z',
  'tui.altScreen.previousPrompt': 'ctrl+up', 'tui.altScreen.nextPrompt': 'ctrl+down',
  'tui.altScreen.search': 'ctrl+f', 'app.clipboard.pasteImage': 'alt+v',
  'app.model.cycleBackward': 'alt+p', 'app.message.followUp': 'ctrl+q', 'app.message.dequeue': 'alt+q',
}));

export function paneProfile(agent?: string): Profile {
  switch (agent) {
    case 'pi': case 'claude': case 'codex': return agent;
    default: return 'shell';
  }
}

export function defaultEntries(profile: Profile): KeyEntry[] {
  return [...defaults[profile], herdrEntry].map(item => ({ ...item }));
}

export function parseKeybindings(contents: string | null): Keybindings {
  const pairs = new Map<string, string | readonly string[]>();
  if (contents === null) return pairs;
  const parsed: unknown = JSON.parse(contents);
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new Error('키 설정은 JSON 객체여야 합니다.');
  for (const [name, value] of Object.entries(parsed)) {
    if (name === '$schema') continue;
    if (typeof value === 'string' || (Array.isArray(value) && value.every((part: unknown) => typeof part === 'string'))) {
      pairs.set(name, value);
    } else {
      throw new Error(`동작 ${name}에 문자열 또는 문자열 목록을 지정하세요.`);
    }
  }
  return pairs;
}

export function resolveEntry(item: SendableEntry, bindings: Keybindings,
  held: ReadonlySet<Latch>, platform: HostPlatform): ResolvedKey {
  let input: string | undefined;
  if (item.type === 'action') {
    const actual = bindings.get(item.value);
    if (actual && typeof actual !== 'string' && actual.length === 0) {
      return { kind: 'disabled', reason: '호스트 키 설정에서 이 동작을 빈 목록으로 껐습니다.' };
    }
    const fallback = (platform === 'wsl' ? wslDefaults.get(item.value) : undefined) ?? piDefaults.get(item.value);
    input = typeof actual === 'string' ? actual : actual?.[0] ?? fallback ?? undefined;
  } else {
    input = item.value;
  }
  if (input === undefined) return { kind: 'disabled', reason: '이 pi 동작에 지정된 키가 없습니다.' };
  const chord = parseChord(input);
  if (!chord) return { kind: 'disabled', reason: `${input || '(빈 키)'}은 지원하는 키 표기가 아닙니다.` };
  if (item.type === 'key' && chord.mods.length === 0) {
    const mods = modifiers.filter(mod => mod !== 'super' && held.has(mod));
    const text = chord.key === 'space' ? ' ' : chord.key === 'plus' ? '+' : [...chord.key].length === 1 ? chord.key : undefined;
    if (!mods.length && text) return { kind: 'raw', value: text, caption: chordCaption(chord), repeats: false };
    return resolveChord({ key: chord.key, mods });
  }
  return resolveChord(chord);
}

const compactModifiers: Readonly<Record<string, string>> = { ctrl: '^', shift: '⇧' };

/**
 * Text shown on a key bar button. A key whose label is still its own caption
 * (no name given) shows the short terminal form, such as ^C or ⇧Tab. `mono` is
 * true for caption-like text, so names in prose keep the interface font.
 */
export function keyFace(item: KeyEntry): { text: string; mono: boolean } {
  let text = item.label;
  const chord = item.type === 'key' ? parseChord(item.value) : null;
  if (chord && chordCaption(chord) === item.label && chord.mods.every(mod => Object.hasOwn(compactModifiers, mod))) {
    text = chord.mods.map(mod => compactModifiers[mod]).join('') + chordCaption({ key: chord.key, mods: [] });
  }
  return { text, mono: /^[\x21-\x7e←→↑↓⇧⌫]+$/u.test(text) };
}

const storageKey = 'beardr.keybar.v1:';
export type BarStorage = Pick<Storage, 'getItem' | 'setItem'>;
const cornersKey = 'beardr.keybar.dpad.v1:';

export function loadDpadCorners(storage: BarStorage | undefined, profile: Profile): DpadCorners {
  const corners = { ...defaultDpadCorners };
  try {
    const stored: unknown = JSON.parse(storage?.getItem(cornersKey + profile) ?? 'null');
    if (stored && typeof stored === 'object' && !Array.isArray(stored)) {
      for (const position of Object.keys(corners) as DpadCorner[]) {
        const value = (stored as Record<string, unknown>)[position];
        if (isCornerValue(value)) corners[position] = value;
      }
    }
  } catch { /* Keep defaults if storage is missing or unreadable. */ }
  return corners;
}

export function saveDpadCorners(storage: BarStorage | undefined, profile: Profile, corners: DpadCorners): boolean {
  if (!storage) return false;
  try {
    storage.setItem(cornersKey + profile, JSON.stringify(corners));
    return true;
  } catch { return false; }
}

function validEntry(value: unknown, profile: Profile): value is KeyEntry {
  if (!value || typeof value !== 'object') return false;
  const obj = value as Record<string, unknown>;
  return typeof obj.id === 'string' && obj.id.trim().length > 0 && typeof obj.label === 'string' && obj.label.trim().length > 0 &&
    typeof obj.value === 'string' && (obj.type === 'key' && parseChord(obj.value) !== null ||
      obj.type === 'latch' && ['ctrl', 'alt', 'shift'].includes(obj.value) ||
      obj.type === 'action' && profile === 'pi' && /^[\w.-]+$/.test(obj.value) ||
      obj.type === 'herdr' && obj.value === 'menu' ||
      obj.type === 'dpad' && obj.value === 'dpad');
}

function recoverEntries(raw: string, profile: Profile): { entries: KeyEntry[]; damaged: boolean } {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      const ids = new Set<string>();
      let hasDpad = false;
      const entries = parsed.filter((item): item is KeyEntry => {
        if (!validEntry(item, profile) || ids.has(item.id) || (item.type === 'dpad' && hasDpad)) return false;
        ids.add(item.id);
        hasDpad ||= item.type === 'dpad';
        return true;
      });
      const damaged = entries.length !== parsed.length;
      return { entries: damaged && !entries.length ? defaultEntries(profile) : entries, damaged };
    }
  } catch { /* The original is retained and backed up before saving. */ }
  return { entries: defaultEntries(profile), damaged: true };
}

export function loadEntries(storage: BarStorage | undefined, profile: Profile): ReturnType<typeof recoverEntries> {
  try {
    const raw = storage?.getItem(storageKey + profile);
    if (raw != null) return recoverEntries(raw, profile);
  } catch { /* Storage may be unavailable. */ }
  return { entries: defaultEntries(profile), damaged: false };
}

export function saveEntries(storage: BarStorage | undefined, profile: Profile, items: KeyEntry[]): boolean {
  if (!storage) return false;
  try {
    const key = storageKey + profile;
    const raw = storage.getItem(key);
    if (raw !== null && recoverEntries(raw, profile).damaged) {
      const timestamp = `beardr.keybar.v1.backup:${profile}:${Date.now()}`;
      let backup = timestamp;
      for (let index = 1; storage.getItem(backup) !== null; index++) backup = `${timestamp}:${index}`;
      storage.setItem(backup, raw);
    }
    storage.setItem(key, JSON.stringify(items));
    return true;
  } catch {
    return false;
  }
}
