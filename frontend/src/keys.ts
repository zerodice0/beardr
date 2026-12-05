export const modifiers = ['ctrl', 'alt', 'shift', 'super'] as const;
export type Modifier = typeof modifiers[number];
export type Latch = Exclude<Modifier, 'super'>;
export interface Chord { key: string; mods: readonly Modifier[] }

const modifierNames = new Map<string, Modifier>([
  ...modifiers.map(mod => [mod, mod] as const),
  ['control', 'ctrl'], ['option', 'alt'], ['opt', 'alt'],
  ['cmd', 'super'], ['command', 'super'], ['meta', 'super'], ['win', 'super'],
]);
const named = new Map(Object.entries({
  escape: 'esc', esc: 'esc', return: 'enter', enter: 'enter', tab: 'tab', space: 'space',
  backspace: 'backspace', bs: 'backspace', up: 'up', down: 'down', left: 'left', right: 'right',
  arrowup: 'up', arrowdown: 'down', arrowleft: 'left', arrowright: 'right', plus: 'plus',
  home: 'home', end: 'end', pageup: 'pageup', pagedown: 'pagedown', insert: 'insert', delete: 'delete',
  clear: 'clear',
}));
const cursorNavigation = new Map([['home', 'H'], ['end', 'F']]);
const tildeNavigation = new Map([['pageup', 5], ['pagedown', 6], ['insert', 2], ['delete', 3]]);
const modifierBits = { shift: 1, alt: 2, ctrl: 4, super: 8 } satisfies Record<Modifier, number>;
const repeatable = new Set(['up', 'down', 'left', 'right', 'backspace', 'delete', 'home', 'end', 'pageup', 'pagedown']);

export type ResolvedKey = { kind: 'logical' | 'raw'; value: string; repeats: boolean; caption: string }
  | { kind: 'disabled'; reason: string };

export function parseChord(input: string): Chord | null {
  const token = input === ' ' ? 'space' : input.trim();
  const parts = token === '+' ? ['plus'] : token.endsWith('++')
    ? [...token.slice(0, -2).split('+'), 'plus'] : token.split('+');
  const base = parts.pop()?.trim() ?? '';
  const mods = new Set<Modifier>();
  for (const part of parts) {
    const mod = modifierNames.get(part.trim().toLowerCase());
    if (!mod || mods.has(mod)) return null;
    mods.add(mod);
  }
  const lower = base.toLowerCase();
  const key = named.get(lower) ?? (/^f(?:[1-9]|1[0-2])$/.test(lower) ? lower : null)
    ?? ([...base].length === 1 && !/[\p{C}\s+]/u.test(base) ? base : null);
  if (!key) return null;
  if (/^[A-Z]$/.test(key)) mods.add('shift');
  return { key: /^[A-Z]$/.test(key) ? lower : key, mods: modifiers.filter(mod => mods.has(mod)) };
}

export function chordName({ key, mods }: Chord): string {
  return [...mods, key].join('+');
}

export function chordCaption({ key, mods }: Chord): string {
  const labels: Record<string, string> = {
    esc: 'Esc', up: '↑', down: '↓', left: '←', right: '→', backspace: '⌫',
    pageup: 'PgUp', pagedown: 'PgDn', plus: '+',
  };
  return [...mods.map(part => part[0].toUpperCase() + part.slice(1)),
    Object.hasOwn(labels, key) ? labels[key] : key[0].toUpperCase() + key.slice(1)].join('+');
}

export function resolveChord(chord: Chord): ResolvedKey {
  const { key, mods } = chord;
  const caption = chordCaption(chord);
  const repeats = repeatable.has(key);
  // herdr parses these keys on attach stdin but does not name them in send-keys.
  const cursor = cursorNavigation.get(key);
  const tilde = tildeNavigation.get(key);
  if (cursor || tilde) {
    const param = 1 + mods.reduce((bits, mod) => bits | modifierBits[mod], 0);
    const suffix = param === 1 ? '' : `;${param}`;
    const value = cursor ? `\x1b[${suffix ? `1${suffix}` : ''}${cursor}` : `\x1b[${tilde}${suffix}~`;
    return { kind: 'raw', value, caption, repeats };
  }
  if (key === 'clear') return { kind: 'disabled', reason: `${caption} 키는 herdr 0.9.5에서 보낼 수 없습니다.` };
  return { kind: 'logical', value: chordName(chord), caption, repeats };
}

// Key normalization follows Ovis (herdr-web-ui, MIT), src/lib/keys.ts:
// https://github.com/devswha/herdr-web-ui/blob/9598c8c00c8a1f1a19f89dcb3be6d6d896b74f25/src/lib/keys.ts
const dataKeys = new Map([['\r', 'enter'], ['\t', 'tab'], ['\x7f', 'backspace'], ['\x1b', 'esc'], ['\x1b[3~', 'delete']]);
for (const [suffix, key] of [['A', 'up'], ['B', 'down'], ['C', 'right'], ['D', 'left']]) {
  dataKeys.set(`\x1b[${suffix}`, key);
  dataKeys.set(`\x1bO${suffix}`, key);
}

export function chordFromData(data: string, held: ReadonlySet<Latch>): Chord | null {
  if (!held.size) return null;
  const key = dataKeys.get(data) ?? ([...data].length === 1 && !/\p{C}/u.test(data)
    ? data === ' ' ? 'space' : data === '+' ? 'plus' : data : null);
  return key === null ? null : { key, mods: modifiers.filter(mod => mod !== 'super' && held.has(mod)) };
}

export function physicalOptionText(event: Pick<KeyboardEvent, 'key' | 'altKey' | 'ctrlKey' | 'metaKey'>,
  held: ReadonlySet<Latch>, isMacOS: boolean): string | null {
  // Like Ovis, keep the layout's text for Option typing without key-bar modifiers.
  if (!isMacOS || !event.altKey || event.ctrlKey || event.metaKey || held.size) return null;
  return [...event.key].length === 1 && !/\p{C}/u.test(event.key) ? event.key : null;
}

export function physicalChord(event: Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'getModifierState'>,
  held: ReadonlySet<Latch>): Chord | null {
  if (['Process', 'Unidentified'].includes(event.key)) return null;
  const letter = /^Key([A-Z])$/.exec(event.code)?.[1]?.toLowerCase();
  const printable = [...event.key].length === 1;
  // Preserve Latin layouts (e.g. Dvorak); use the physical letter when a
  // shortcut reports a non-Latin letter, a symbol, or an Alt dead key.
  const key = letter && (printable && !/^[a-z]$/i.test(event.key) || event.altKey && event.key === 'Dead')
    ? letter : event.key.toLowerCase();
  if (held.size === 0 && (event.ctrlKey || event.metaKey) && !event.altKey &&
      (key === 'v' || (event.metaKey && key === 'c'))) return null;
  const base = parseChord(key);
  if (!base) return null;
  const navigation = cursorNavigation.has(base.key) || tildeNavigation.has(base.key) || base.key === 'clear';
  if (!navigation && event.getModifierState('AltGraph')) return null;
  const modSet = new Set<Modifier>(held);
  if (event.ctrlKey) modSet.add('ctrl');
  if (event.altKey) modSet.add('alt');
  if (event.metaKey) modSet.add('super');
  // Shift used to type a character (A or ?) is text, not a terminal chord.
  if (modSet.size === 0 && printable) return null;
  if (event.shiftKey) modSet.add('shift');
  if (modSet.size === 0 && !navigation) return null;
  return { key: base.key, mods: modifiers.filter(mod => modSet.has(mod)) };
}
