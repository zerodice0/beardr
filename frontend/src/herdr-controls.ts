import { byId } from './editor.ts';
import { actions, matchHerdrKey, sameChord, symbolLabels, usableKeys } from './herdr-commands.ts';
import { paneProfile, piDefaults, wslDefaults, type Keybindings } from './keybar-model.ts';
import { chordCaption, parseChord, type Chord } from './keys.ts';
import type { HerdrAction, HerdrKeys, PaneInfo, Transport } from './transport.ts';

const names = Object.keys(actions) as HerdrAction[];
const caption = (chord: Chord) => chordCaption({ ...chord, key: symbolLabels.get(chord.key) ?? chord.key });

function overlapsPi(pane: PaneInfo, bindings: Keybindings, prefix: Chord) {
  if (paneProfile(pane.agent) !== 'pi') return false;
  const effective = new Map<string, string | readonly string[] | null>(piDefaults);
  if (pane.host.platform === 'wsl') wslDefaults.forEach((value, name) => effective.set(name, value));
  bindings.forEach((value, name) => effective.set(name, value));
  return [...effective.values()].some(value => (typeof value === 'string' ? [value] : value ?? []).some(input => {
    const chord = parseChord(input);
    return chord && sameChord(prefix, chord);
  }));
}

export function bindHerdrControls(transport: Transport, options: {
  enabled: boolean;
  save: (enabled: boolean) => void;
  pane: () => PaneInfo | undefined;
  bindings: () => Keybindings;
  ready: () => boolean;
  prepare: () => void;
  focus: () => void;
  showBar: (pending: boolean) => void;
  notice: (text: string) => void;
  literal: (prefix: Chord) => void;
  run: (pane: PaneInfo, command: HerdrAction) => void;
}) {
  const settings = byId('herdr-settings');
  const source = byId('herdr-source');
  const list = byId('herdr-bindings');
  const conflict = byId('herdr-conflict');
  const enabled = byId<HTMLInputElement>('herdr-shortcuts');
  const reload = byId<HTMLButtonElement>('herdr-reload');
  const guide = byId('herdr-guide');
  let keys: HerdrKeys | undefined;
  let keyHost: string | undefined;
  let generation = 0;
  let loading = false;
  enabled.checked = options.enabled;
  enabled.onchange = () => options.save(enabled.checked);
  reload.onclick = () => { void load(true); };

  function describe() {
    const pane = options.pane();
    const available = !!transport.readHerdrKeys && !!pane;
    settings.hidden = !transport.herdrCommand;
    enabled.disabled = !available || !keys;
    reload.disabled = !available || loading;
    list.replaceChildren();
    conflict.hidden = true;
    const origin = keys?.source === 'config' ? '호스트 설정' : 'herdr 기본값';
    source.textContent = `${pane ? `${pane.host.label} · ` : ''}${loading ? '단축키를 읽는 중입니다.' : keys ? origin :
      '단축키를 확인할 수 없어 키 입력을 터미널에 보냅니다.'}`;
    if (!pane || !keys) return;
    const prefix = keys.prefix && caption(keys.prefix);
    if (prefix && keys.prefix) {
      source.textContent += ` · 접두키 ${prefix}. 두 번 누르면 터미널로 한 번 보냅니다.`;
      if (overlapsPi(pane, options.bindings(), keys.prefix)) {
        conflict.textContent = `${prefix}는 pi에서도 사용합니다. 이 설정을 켜면 pi에 보낼 때 두 번 누르세요.`;
        conflict.hidden = false;
      }
    }
    for (const name of names) {
      const shortcuts = keys.commands.filter(item => item.command === name && (!item.prefix || prefix));
      if (!shortcuts.length) continue;
      const term = document.createElement('dt');
      const value = document.createElement('dd');
      term.textContent = actions[name];
      value.textContent = shortcuts.map(item => `${item.prefix ? `${prefix} → ` : ''}${caption(item)}`).join(', ');
      list.append(term, value);
    }
  }

  function invalidate() {
    ++generation;
    keyHost = undefined;
    keys = undefined;
    loading = false;
    cancel();
    describe();
  }

  async function load(force = false) {
    const host = options.pane()?.host.id;
    if (!force && host && host === keyHost && keys && transport.readHerdrKeys && transport.herdrCommand) {
      describe(); // The pane's pi bindings can differ even on the same host.
      return;
    }
    const token = ++generation;
    keyHost = host;
    keys = undefined;
    loading = !!host && !!transport.readHerdrKeys && !!transport.herdrCommand;
    describe();
    if (!loading || !host || !transport.readHerdrKeys) return;
    const next = await transport.readHerdrKeys(host).catch(() => undefined);
    if (generation !== token || options.pane()?.host.id !== host) return;
    keys = usableKeys(next);
    loading = false;
    describe();
  }

  function cancel(restore = false) {
    if (guide.hidden) return;
    guide.hidden = true;
    options.showBar(false);
    if (restore) options.focus();
  }

  function open() {
    if (!transport.herdrCommand || !options.ready() || !guide.hidden || document.querySelector('dialog[open]')) return;
    options.prepare();
    guide.replaceChildren();
    function button(label: string, hint: string | undefined, press: () => void) {
      const node = document.createElement('button');
      node.type = 'button';
      node.textContent = label;
      if (hint) {
        const kbd = document.createElement('kbd');
        kbd.textContent = hint;
        node.append(kbd);
      }
      node.onclick = press;
      guide.append(node);
      return node;
    }
    button('취소', 'Esc', () => cancel(true));
    for (const command of names) {
      const chord = keys?.commands.find(item => item.command === command && item.prefix);
      button(actions[command], chord && caption(chord), () => execute(command)).dataset.command = command;
    }
    if (keys?.prefix) button('접두키 보내기', caption(keys.prefix), () => execute('literal'));
    guide.hidden = false;
    options.showBar(true);
    guide.scrollLeft = 0;
    // A non-editable target lets the next physical letter reach us even on Korean layouts.
    guide.focus({ preventScroll: true });
  }

  function execute(command: HerdrAction | 'literal' | 'unsupported' | 'cancel') {
    const pane = options.pane();
    cancel(true);
    if (!pane || !options.ready() || command === 'cancel') return;
    if (command === 'unsupported') options.notice('beardr에서 지원하지 않는 herdr 명령입니다.');
    else if (command === 'literal') { if (keys?.prefix) options.literal(keys.prefix); }
    else options.run(pane, command);
  }

  function keydown(event: KeyboardEvent) {
    const pending = !guide.hidden;
    if (!pending && (!enabled.checked || !transport.readHerdrKeys || !keys || !transport.herdrCommand ||
        !options.ready() || document.querySelector('dialog[open]'))) return false;
    const command = matchHerdrKey(event, keys, pending);
    if (command === 'ignore') return false;
    if (command === 'pass') { cancel(true); return false; }
    if (command === 'enter') open();
    else if (command !== 'repeat') execute(command);
    return true;
  }

  guide.addEventListener('keydown', event => {
    if (event.key === 'Tab' || (event.target !== guide && ['Enter', ' '].includes(event.key))) return;
    if (keydown(event)) { event.preventDefault(); event.stopPropagation(); }
  });
  guide.addEventListener('focusout', event => {
    if (!guide.contains(event.relatedTarget as Node | null)) cancel();
  });
  document.addEventListener('pointerdown', event => {
    if (!guide.hidden && !guide.contains(event.target as Node)) cancel();
  }, true);
  for (const type of ['compositionstart', 'beforeinput', 'paste']) {
    document.addEventListener(type, () => cancel(true), true);
  }
  return { load, invalidate, describe, open, cancel, keydown };
}
