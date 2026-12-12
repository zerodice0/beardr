import { modifiers, parseChord, type Chord } from './keys.ts';
import { hostAllowsPane, type HerdrAction, type HerdrCommand, type HerdrKeys, type HerdrResult,
  type HostStatus, type PaneInfo } from './transport.ts';

export const actions = {
  'new-tab': '새 탭', 'split-right': '오른쪽에 패널 추가', 'split-down': '아래에 패널 추가',
  'tab-prev': '이전 탭', 'tab-next': '다음 탭',
  'pane-left': '왼쪽 패널', 'pane-right': '오른쪽 패널', 'pane-up': '위쪽 패널', 'pane-down': '아래쪽 패널',
  goto: '에이전트 선택',
} satisfies Record<HerdrAction, string>;

export const requests: Record<Exclude<HerdrAction, 'goto'>, HerdrCommand> = {
  'new-tab': { command: 'new-tab' },
  'split-right': { command: 'split', direction: 'right' }, 'split-down': { command: 'split', direction: 'down' },
  'tab-prev': { command: 'tab-step', delta: -1 }, 'tab-next': { command: 'tab-step', delta: 1 },
  'pane-left': { command: 'pane-neighbor', direction: 'left' }, 'pane-right': { command: 'pane-neighbor', direction: 'right' },
  'pane-up': { command: 'pane-neighbor', direction: 'up' }, 'pane-down': { command: 'pane-neighbor', direction: 'down' },
};

export function targetOf(pane: PaneInfo) {
  return { hostId: pane.host.id, workspaceId: pane.workspace.id, paneId: pane.paneId, terminalId: pane.terminalId };
}

export function findExactPane(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined,
  hostId: string, target: NonNullable<HerdrResult['pane']>) {
  if (!hostAllowsPane(hostId, hosts)) return;
  return panes.find(pane => pane.host.id === hostId && pane.workspace.id === target.workspaceId &&
    pane.tab.id === target.tabId && pane.paneId === target.paneId && pane.terminalId === target.terminalId);
}

const symbols = new Map([['-', 'minus'], [',', 'comma'], ['&', 'ampersand'], ['`', 'backtick'], ['+', 'plus']]);
export const symbolLabels = new Map([...symbols].map(([glyph, name]) => [name, glyph]));

export function sameChord(a: Chord, b: Chord) {
  return (symbols.get(a.key) ?? a.key) === (symbols.get(b.key) ?? b.key) && a.mods.length === b.mods.length && a.mods.every(mod => b.mods.includes(mod));
}

export function usableKeys(keys?: HerdrKeys) {
  const valid = (chord: Chord) => !!chord && typeof chord.key === 'string' && !!chord.key &&
    Array.isArray(chord.mods) && chord.mods.every(mod => modifiers.includes(mod)) && new Set(chord.mods).size === chord.mods.length;
  if (!keys || (keys.source !== 'config' && keys.source !== 'defaults') || (keys.prefix !== null && !valid(keys.prefix)) ||
      !Array.isArray(keys.commands) || !Array.isArray(keys.unsupported) ||
      !keys.unsupported.every(item => valid(item) && typeof item.prefix === 'boolean')) return;
  const commands: HerdrKeys['commands'] = [];
  const unsupported = [...keys.unsupported];
  for (const item of keys.commands) {
    if (typeof item?.command !== 'string') return;
    const validKey = valid(item) && typeof item.prefix === 'boolean';
    if (!Object.hasOwn(actions, item.command)) {
      // A future action must not let a conflicting shortcut invoke a known action.
      if (validKey) unsupported.push({ key: item.key, mods: item.mods, prefix: item.prefix });
      continue;
    }
    if (!validKey) return;
    commands.push(item);
  }
  return commands.length === keys.commands.length ? keys : { ...keys, commands, unsupported };
}

export function createHerdrRunner(run: (pane: PaneInfo, command: HerdrAction) => Promise<void>, notice: (text: string) => void) {
  let pending = false;
  return async (pane: PaneInfo, command: HerdrAction) => {
    if (pending) {
      notice('앞서 요청한 herdr 명령을 실행하고 있습니다. 잠시 기다려 주세요.');
      return;
    }
    pending = true;
    try { await run(pane, command); }
    finally { pending = false; }
  };
}

type KeyEvent = Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'shiftKey' | 'altKey' | 'metaKey' | 'repeat' |
  'isComposing' | 'keyCode' | 'getModifierState'>;
type Match = HerdrAction | 'enter' | 'literal' | 'cancel' | 'unsupported' | 'pass' | 'ignore' | 'repeat';

/** Only physical keydowns enter here. Never turn text, pi actions, or latched modifiers into commands. */
export function matchHerdrKey(event: KeyEvent, keys: HerdrKeys | undefined, pending: boolean): Match {
  if (event.isComposing || event.keyCode === 229 || ['Dead', 'Process', 'Unidentified'].includes(event.key) ||
      event.getModifierState('AltGraph')) return 'pass';
  if (['Control', 'Shift', 'Meta', 'Alt', 'CapsLock'].includes(event.key)) return 'ignore';
  if (pending && event.key === 'Escape') return 'cancel';
  const physical = /^(?:Key([A-Z])|Digit([0-9]))$/.exec(event.code);
  const position = (physical?.[1] ?? physical?.[2])?.toLowerCase();
  const lower = event.key.toLowerCase();
  const text = /^f(?:1[3-9]|2[0-4])$/.test(lower) ? lower : parseChord(lower)?.key;
  if (((event.metaKey || event.ctrlKey) && !event.altKey && (position === 'v' || text === 'v')) ||
      (event.shiftKey && event.key === 'Insert') || (event.metaKey && (position === 'c' || text === 'c'))) return 'pass';
  if (!keys) return pending ? 'unsupported' : 'pass';
  const mods = modifiers.filter(mod => ({ ctrl: event.ctrlKey, shift: event.shiftKey, alt: event.altKey, super: event.metaKey })[mod]);
  // Prefer a host binding for the physical letter, then the generated character (including Hangul jamo).
  for (const key of new Set([position, text])) {
    if (!key) continue;
    const chord = { key, mods };
    const matches = keys.commands.filter(item => item.prefix === pending && sameChord(item, chord));
    const prefix = keys.prefix && sameChord(keys.prefix, chord);
    if (pending && prefix) return event.repeat ? 'repeat' : 'literal';
    if (keys.unsupported.some(item => item.prefix === pending && sameChord(item, chord)) ||
        new Set(matches.map(item => item.command)).size > 1 || (prefix && matches.length)) return pending ? 'unsupported' : 'pass';
    if (prefix || matches.length) return event.repeat ? 'repeat' : prefix ? 'enter' : matches[0].command;
  }
  return pending ? 'unsupported' : 'pass';
}
