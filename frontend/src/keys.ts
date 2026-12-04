export const modifiers = ['ctrl', 'alt', 'shift', 'super'] as const;
export type Modifier = typeof modifiers[number];
export type Latch = Exclude<Modifier, 'super'>;
export interface Chord { key: string; mods: readonly Modifier[] }

const named = new Map(Object.entries({
  escape: 'esc', esc: 'esc', return: 'enter', enter: 'enter', tab: 'tab', space: 'space',
  backspace: 'backspace', bs: 'backspace', up: 'up', down: 'down', left: 'left', right: 'right',
  arrowup: 'up', arrowdown: 'down', arrowleft: 'left', arrowright: 'right', plus: 'plus',
  home: 'home', end: 'end', pageup: 'pageup', pagedown: 'pagedown', insert: 'insert', delete: 'delete',
  clear: 'clear',
}));
const unsupported = new Set(['home', 'end', 'pageup', 'pagedown', 'insert', 'delete', 'clear']);
const rawNavigation = new Map(Object.entries({
  home: '\x1b[H', end: '\x1b[F', pageup: '\x1b[5~', pagedown: '\x1b[6~',
  insert: '\x1b[2~', delete: '\x1b[3~',
}));
const repeatable = new Set(['up', 'down', 'left', 'right', 'backspace', 'delete', 'home', 'end', 'pageup', 'pagedown']);

export type ResolvedKey = { kind: 'logical' | 'raw'; value: string; repeats: boolean; caption: string }
  | { kind: 'disabled'; reason: string };

export function parseChord(input: string): Chord | null {
  const token = input === ' ' ? 'space' : input.trim();
  const parts = token === '+' ? ['plus'] : token.endsWith('++')
    ? [...token.slice(0, -2).split('+'), 'plus'] : token.split('+');
  const base = parts.pop()?.trim() ?? '';
  const mods = new Set(parts.map(part => part.trim().toLowerCase()));
  if (mods.size !== parts.length || [...mods].some(mod => !modifiers.some(known => known === mod))) return null;
  const lower = base.toLowerCase();
  const key = named.get(lower) ?? (/^f(?:[1-9]|1[0-2])$/.test(lower) ? lower : null)
    ?? ([...base].length === 1 && !/[\p{C}\s+]/u.test(base) ? base : null);
  if (!key) return null;
  if (/^[A-Z]$/.test(key)) mods.add('shift');
  return { key: /^[A-Z]$/.test(key) ? lower : key, mods: modifiers.filter(mod => mods.has(mod)) };
}

export function chordCaption({ key, mods }: Chord): string {
  const labels: Record<string, string> = {
    esc: 'Esc', up: '↑', down: '↓', left: '←', right: '→', backspace: '⌫',
    pageup: 'PgUp', pagedown: 'PgDn', plus: '+',
  };
  return [...mods.map(part => part[0].toUpperCase() + part.slice(1)),
    Object.hasOwn(labels, key) ? labels[key] : key[0].toUpperCase() + key.slice(1)].join('+');
}

export function resolveChord(chord: Chord, allowRawNavigation = false): ResolvedKey {
  const { key, mods } = chord;
  const caption = chordCaption(chord);
  const repeats = repeatable.has(key);
  const raw = mods.length === 0 && allowRawNavigation ? rawNavigation.get(key) : undefined;
  if (raw) return { kind: 'raw', value: raw, caption, repeats };
  if (unsupported.has(key)) return { kind: 'disabled', reason: `${caption} 키는 herdr 0.9.5에서 논리 키로 보낼 수 없습니다.` };
  return { kind: 'logical', value: [...mods, key].join('+'), caption, repeats };
}

export function physicalChord(event: Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'getModifierState'>,
  held: ReadonlySet<Latch>): Chord | null {
  if (event.getModifierState('AltGraph') || ['Dead', 'Process', 'Unidentified'].includes(event.key)) return null;
  if (held.size === 0 && (event.ctrlKey || event.metaKey) && !event.altKey &&
      (event.code === 'KeyV' || (event.metaKey && event.code === 'KeyC'))) return null;
  const printable = [...event.key].length === 1;
  const modSet = new Set<Modifier>(held);
  if (event.ctrlKey) modSet.add('ctrl');
  if (event.altKey) modSet.add('alt');
  if (event.metaKey) modSet.add('super');
  // Shift used to type a character (A or ?) is text, not a terminal chord.
  if (modSet.size === 0 && printable) return null;
  if (event.shiftKey) modSet.add('shift');
  if (modSet.size === 0) return null;
  // Use the unshifted letter for a chord; retain the actual layout's character.
  const base = parseChord(printable ? event.key.toLowerCase() : event.key);
  if (!base) return null;
  return { key: base.key, mods: modifiers.filter(mod => modSet.has(mod)) };
}
