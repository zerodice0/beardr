import assert from 'node:assert/strict';
import test from 'node:test';
import { FakeTransport } from '../src/fake-transport.ts';
import { defaultDpadCorners, defaultEntries, dpadEntry, keyFace, loadDpadCorners, loadEntries, parseKeybindings, resolveEntry,
  saveDpadCorners, saveEntries, type KeyEntry } from '../src/keybar-model.ts';
import { chordCaption, chordFromData, chordName, parseChord, physicalChord, physicalOptionText, resolveChord, type Latch } from '../src/keys.ts';

const thinking = { type: 'action', value: 'app.thinking.cycle', id: 'thinking', label: '생각 수준' } as const;
const held = new Set<Latch>();

test('a missing file uses pi defaults, an override sends its first key, and an empty array sends nothing', async () => {
  for (const [hostId, expected] of [['local', 'shift+tab'], ['review', 'ctrl+shift+x'], ['quiet', null]] as const) {
    const recorded: unknown[] = [];
    const fake = new FakeTransport(input => { recorded.push(input); });
    const pane = (await fake.listPanes()).find(item => item.host.id === hostId)!;
    const stream = fake.attach(hostId, pane.terminalId, 40, 16, {});
    try {
      const key = resolveEntry(thinking, parseKeybindings(await fake.readKeybindings(hostId)), held, pane.host.platform);
      if (key.kind === 'disabled') assert.match(key.reason, /빈 목록/);
      else {
        assert.equal(key.kind, 'logical');
        assert.equal(await stream.inputReady, true);
        await stream.sendKeys([key.value]);
      }
      assert.deepEqual(recorded, expected ? [{ kind: 'logical', keys: [expected] }] : []);
      const chunks = [];
      stream.close();
      for await (const chunk of stream.output) chunks.push(chunk);
      assert.equal(chunks.length, expected ? 3 : 2);
      assert.equal(chunks.at(-1)?.offset, chunks.reduce((total, chunk) => total + chunk.data.byteLength, 0));
    } finally { stream.close(); }
  }
});

test('missing actions use defaults, while unknown, invalid and unsupported host keys remain disabled', () => {
  assert.equal(resolveEntry(thinking, parseKeybindings('{"$schema":"example"}'), held, 'linux').kind, 'logical');
  for (const value of ['', 'combo+enter', 'Clear']) {
    assert.equal(resolveEntry(thinking, parseKeybindings(JSON.stringify({ [thinking.value]: value })), held, 'linux').kind, 'disabled');
  }
  assert.equal(resolveEntry({ ...thinking, value: 'future.action' }, new Map(), held, 'linux').kind, 'disabled');
  assert.throws(() => parseKeybindings('{"app.thinking.cycle":[0]}'), /문자열/);
  assert.throws(() => parseKeybindings('[]'), /객체/);
});

test('herdr aliases, symbols, modifiers and raw navigation are resolved without downgrading chords', () => {
  for (const [key, logical] of [
    ['Shift+Return', 'shift+enter'], ['Escape', 'esc'], ['ctrl++', 'ctrl+plus'], ['+', 'plus'],
    ['alt+ctrl+space', 'ctrl+alt+space'], ['alt+shift+ArrowUp', 'alt+shift+up'],
    ['ctrl+super+k', 'ctrl+super+k'], ['shift+F12', 'shift+f12'], ['ctrl+]', 'ctrl+]'], [' ', 'space'],
  ]) {
    const result = resolveChord(parseChord(key)!);
    assert.equal(result.kind === 'logical' && result.value, logical, key);
  }
  assert.equal(parseChord('ctrl+ctrl+w'), null);
});

test('modifier aliases are case-insensitive and use canonical names and captions', () => {
  for (const [input, canonical] of [
    ['ctrl+cmd+shift+t', 'ctrl+shift+super+t'], [' CoMmAnD + K ', 'shift+super+k'],
    ['META+k', 'super+k'], ['Win+k', 'super+k'], ['CONTROL+w', 'ctrl+w'],
    ['Option+t', 'alt+t'], ['oPt+t', 'alt+t'], ['ctrl+opt++', 'ctrl+alt+plus'],
    ['Cmd+PageUp', 'super+pageup'],
  ]) {
    const chord = parseChord(input);
    assert.ok(chord, input);
    assert.equal(chordName(chord), canonical);
    assert.deepEqual(parseChord(canonical), chord);
  }
  assert.equal(chordCaption(parseChord('ctrl+cmd+shift+t')!), 'Ctrl+Shift+Super+T');
  for (const input of ['ctrl+control+t', 'option+opt+t', 'cmd+win+t', 'super+meta+t', 'unknown+t', 'cmd', 'cmd+']) {
    assert.equal(parseChord(input), null, input);
  }
});

test('ordinary buttons use held modifiers; saved chords and pi actions do not alter the held set', () => {
  const latch = new Set<Latch>(['alt', 'shift']);
  function logical(chord: KeyEntry) {
    if (chord.type === 'latch' || chord.type === 'dpad' || chord.type === 'herdr') throw new Error('expected a key');
    const key = resolveEntry(chord, new Map(), latch, 'linux');
    return key.kind === 'logical' && key.value;
  }
  const arrow = { id: 'up', type: 'key', value: 'up', label: 'Up' } as const;
  assert.equal(logical(arrow), 'alt+shift+up');
  assert.equal(logical({ ...arrow, value: 'ctrl+up' }), 'ctrl+up');
  assert.equal(logical(thinking), 'shift+tab');
  assert.deepEqual([...latch], ['alt', 'shift']);
});

test('standalone text buttons send raw input unless a modifier is fixed', () => {
  for (const [value, text] of [['a', 'a'], ['한', '한'], ['plus', '+'], ['space', ' ']]) {
    const item = { type: 'key', id: value, label: value, value } as const;
    const raw = resolveEntry(item, new Map(), held, 'linux');
    assert.equal(raw.kind === 'raw' && raw.value, text);
    const logical = resolveEntry(item, new Map(), new Set<Latch>(['alt']), 'linux');
    assert.equal(logical.kind === 'logical' && logical.value, `alt+${value}`);
  }
});

test('hardware letters and browser paste use the raw path, while modified specials are logical', () => {
  const event = { key: 'A', code: 'KeyA', shiftKey: true, ctrlKey: false, altKey: false, metaKey: false, getModifierState: () => false };
  assert.equal(physicalChord(event, held), null);
  assert.equal(physicalChord({ ...event, key: 'v', code: 'KeyV', shiftKey: false, ctrlKey: true }, held), null);
  assert.deepEqual(physicalChord({ ...event, key: 'Enter', code: 'Enter' }, held), { key: 'enter', mods: ['shift'] });
  assert.deepEqual(physicalChord(event, new Set<Latch>(['ctrl'])), { key: 'a', mods: ['ctrl', 'shift'] });
});

test('key bar preferences retain customized order and an intentionally empty profile', () => {
  const map = new Map<string, string>();
  const storage = { getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { map.set(key, value); } };
  const edited = defaultEntries('shell').slice(0, 2).reverse();
  edited[0].label = 'renamed';
  assert.equal(saveEntries(storage, 'shell', edited), true);
  assert.deepEqual(loadEntries(storage, 'shell').entries, edited);
  assert.equal(saveEntries(storage, 'pi', []), true);
  assert.deepEqual(loadEntries(storage, 'pi').entries, []);
  assert.deepEqual(loadEntries(storage, 'codex').entries, defaultEntries('codex'));
  assert.equal(saveEntries(undefined, 'pi', edited), false);
});

test('pi actions, saved chords and hardware navigation share the same raw CSI encoder', () => {
  const event = { key: '', code: '', shiftKey: false, ctrlKey: false, altKey: false, metaKey: false,
    getModifierState: () => false };
  for (const [key, tail, modified] of [
    ['Home', 'H', '1;5H'], ['End', 'F', '1;5F'], ['PageUp', '5~', '5;5~'],
    ['PageDown', '6~', '6;5~'], ['Insert', '2~', '2;5~'], ['Delete', '3~', '3;5~'],
  ]) {
    for (const [input, value, ctrlKey] of [[key, tail, false], [`ctrl+${key}`, modified, true]] as const) {
      for (const resolved of [
        resolveEntry(thinking, new Map([[thinking.value, input]]), held, 'linux'),
        resolveEntry({ type: 'key', id: 'nav', label: key, value: input }, new Map(), held, 'linux'),
        resolveChord(physicalChord({ ...event, key, code: key, ctrlKey }, held)!),
      ]) assert.equal(resolved.kind === 'raw' && resolved.value, `\x1b[${value}`);
    }
  }
  const all = resolveChord(parseChord('super+ctrl+alt+shift+Delete')!);
  assert.equal(all.kind === 'raw' && all.value, '\x1b[3;16~');
  assert.equal(resolveChord(parseChord('Clear')!).kind, 'disabled');
});

test('hardware chords use a physical letter for non-Latin and Option keys, but preserve Latin layouts', () => {
  const event = { key: 'ㅊ', code: 'KeyC', shiftKey: false, ctrlKey: true, altKey: false, metaKey: false,
    getModifierState: () => false };
  assert.deepEqual(physicalChord(event, held), { key: 'c', mods: ['ctrl'] });
  assert.deepEqual(physicalChord({ ...event, key: 'C', code: 'KeyI', shiftKey: true }, held), { key: 'c', mods: ['ctrl', 'shift'] });
  for (const key of ['∂', 'Dead']) {
    assert.deepEqual(physicalChord({ ...event, key, code: 'KeyD', ctrlKey: false, altKey: true }, held), { key: 'd', mods: ['alt'] });
  }
  for (const key of ['Unidentified', 'Process']) assert.equal(physicalChord({ ...event, key }, held), null);
  assert.equal(physicalChord({ ...event, key: 'ㅍ', code: 'KeyV' }, held), null);
  assert.equal(physicalChord({ ...event, getModifierState: () => true }, held), null);
});

const optionEvent = { key: 'å', code: 'KeyA', altKey: true, ctrlKey: false, metaKey: false, shiftKey: false,
  getModifierState: () => false };

test('macOS Option sends the layout character unchanged, even when Shift is held on the keyboard', () => {
  for (const [key, code, shiftKey] of [
    ['å', 'KeyA', false], ['@', 'KeyL', false], ['[', 'Digit5', false], ['Å', 'KeyA', true],
  ] as const) {
    const event = { ...optionEvent, key, code, shiftKey };
    assert.equal(physicalOptionText(event, held, true), key);
  }
});

test('macOS Option keeps named keys on the existing Alt chord path', () => {
  for (const [key, kind, value] of [
    ['Enter', 'logical', 'alt+enter'], ['Tab', 'logical', 'alt+tab'], ['ArrowUp', 'logical', 'alt+up'],
    ['Backspace', 'logical', 'alt+backspace'], ['Home', 'raw', '\x1b[1;3H'],
  ] as const) {
    const event = { ...optionEvent, key, code: key };
    assert.equal(physicalOptionText(event, held, true), null);
    const result = resolveChord(physicalChord(event, held)!);
    assert.equal(result.kind === kind && result.value, value);
  }
  assert.equal(physicalOptionText({ ...optionEvent, key: 'Dead' }, held, true), null);
});

test('the Option text exception leaves non-macOS Alt, held modifiers, and Ctrl or Meta chords unchanged', () => {
  const alt = new Set<Latch>(['alt']);
  const optionL = { ...optionEvent, key: '@', code: 'KeyL' };
  const plainL = { ...optionL, key: 'l', altKey: false };
  for (const [event, latches, macOS, mods] of [
    [optionL, held, false, ['alt']], [optionL, alt, true, ['alt']], [plainL, alt, true, ['alt']],
    [{ ...optionL, ctrlKey: true }, held, true, ['ctrl', 'alt']],
    [{ ...optionL, metaKey: true }, held, true, ['alt', 'super']],
  ] as const) {
    assert.equal(physicalOptionText(event, latches, macOS), null);
    assert.deepEqual(physicalChord(event, latches), { key: 'l', mods });
  }
});

test('soft keyboard data uses only held modifiers and never treats a text run as a chord', () => {
  const fixed = new Set<Latch>(['ctrl', 'alt', 'shift']);
  for (const [data, key] of [['c', 'c'], ['C', 'C'], ['+', 'plus'], [' ', 'space'], ['\r', 'enter'], ['\x7f', 'backspace'],
    ['\x1b', 'esc'], ['\x1b[A', 'up'], ['\x1bOD', 'left']]) {
    assert.deepEqual(chordFromData(data, fixed), { key, mods: ['ctrl', 'alt', 'shift'] });
  }
  assert.equal(chordFromData('two', fixed), null);
  assert.equal(chordFromData('c', held), null);
});

test('directional pad corners retain empty slots and are stored per profile without rewriting the key list', () => {
  const values = new Map<string, string>();
  const storage = { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => { values.set(key, value); } };
  assert.deepEqual(loadDpadCorners(storage, 'pi'), defaultDpadCorners);
  const customized = { nw: '', ne: 'f2', sw: 'tab' };
  assert.equal(saveDpadCorners(storage, 'pi', customized), true);
  assert.deepEqual(loadDpadCorners(storage, 'pi'), customized);
  assert.deepEqual(loadDpadCorners(storage, 'shell'), defaultDpadCorners);
  assert.equal(values.size, 1);
  storage.setItem('beardr.keybar.dpad.v1:pi', '{"nw":"dpad","ne":"delete","sw":null,"se":"right"}');
  assert.deepEqual(loadDpadCorners(storage, 'pi'), { ...defaultDpadCorners, ne: 'delete' });
  assert.equal(saveDpadCorners(storage, 'pi', { ...defaultDpadCorners }), true);
  assert.deepEqual(loadDpadCorners(storage, 'pi'), defaultDpadCorners);
});

test('the pi and shell presets use a single directional pad instead of arrows', () => {
  const defaults = defaultEntries('pi');
  assert.deepEqual(defaults.map(({ type, value, label }) => [type, value, label]), [
    ['key', 'esc', 'Esc'], ['action', 'app.clear', '^C'], ['action', 'tui.input.newLine', '줄바꿈'],
    ['latch', 'ctrl', 'Ctrl'], ['latch', 'alt', 'Alt'], ['latch', 'shift', 'Shift'],
    ['dpad', 'dpad', '✥'], ['herdr', 'menu', 'herdr'],
  ]);
  assert.deepEqual(defaults.flatMap(item => {
    if (item.type === 'latch' || item.type === 'dpad' || item.type === 'herdr') return [];
    const key = resolveEntry(item, new Map([['app.interrupt', 'ctrl+g']]), held, 'linux');
    return [key.kind === 'logical' && key.value];
  }), ['esc', 'ctrl+c', 'shift+enter']);
  assert.deepEqual(defaultEntries('shell').map(({ value }) => value), ['esc', 'tab', 'ctrl+c', 'ctrl', 'alt', 'shift', 'dpad', 'enter', 'menu']);
  for (const profile of ['claude', 'codex'] as const) {
    assert.deepEqual(defaultEntries(profile).map(({ value }) => value),
      ['esc', 'tab', 'ctrl+c', 'shift+tab', 'ctrl', 'alt', 'shift', 'left', 'down', 'up', 'right', 'enter', 'menu']);
  }
});

test('existing stored arrows remain intact, and a stored pad is unique even across different IDs', () => {
  const entries = ([['left', '←'], ['down', '↓'], ['up', '↑'], ['right', '→']] as const)
    .map(([value, label]) => ({ id: value, type: 'key', value, label }));
  for (const profile of ['pi', 'shell'] as const) {
    const raw = JSON.stringify(entries);
    const storage = { getItem: () => raw, setItem: () => assert.fail('loading must never rewrite the original') };
    assert.deepEqual(loadEntries(storage, profile), { entries, damaged: false });
  }
  const mixed = [entries[0], dpadEntry, { ...dpadEntry, id: 'another-pad' }];
  assert.deepEqual(loadEntries({ getItem: () => JSON.stringify(mixed), setItem: () => {} }, 'pi'),
    { entries: mixed.slice(0, 2), damaged: true });
});

test('pi actions still resolve when added to the key bar and respect host bindings', () => {
  for (const [value, expected] of Object.entries({
    'app.interrupt': 'esc', 'app.thinking.cycle': 'shift+tab', 'app.message.followUp': 'alt+enter',
    'app.tools.expand': 'ctrl+o', 'app.thinking.toggle': 'ctrl+t', 'app.model.select': 'ctrl+l',
    'app.model.cycleForward': 'ctrl+p',
  })) {
    const result = resolveEntry({ ...thinking, value }, new Map(), held, 'linux');
    assert.equal(result.kind === 'logical' && result.value, expected);
  }
  for (const [value, expected] of Object.entries({
    'app.message.followUp': 'ctrl+q', 'app.message.dequeue': 'alt+q', 'tui.editor.undo': 'alt+z',
    'tui.altScreen.search': 'ctrl+f', 'app.model.cycleBackward': 'alt+p', 'app.clipboard.pasteImage': 'alt+v',
    'tui.altScreen.previousPrompt': 'ctrl+up', 'tui.altScreen.nextPrompt': 'ctrl+down',
  })) {
    const result = resolveEntry({ ...thinking, value }, new Map(), held, 'wsl');
    assert.equal(result.kind === 'logical' && result.value, expected);
  }
  const action = { ...thinking, value: 'app.message.followUp' };
  const override = resolveEntry(action, new Map([[action.value, 'alt+enter']]), held, 'wsl');
  assert.equal(override.kind === 'logical' && override.value, 'alt+enter');
});

test('damaged storage keeps valid unique entries and preserves every backup, even at the same time', t => {
  t.mock.method(Date, 'now', () => 1234567890);
  const key = 'beardr.keybar.v1:shell';
  const oldBackup = 'beardr.keybar.v1.backup:shell';
  const backup = `${oldBackup}:1234567890`;
  const entries = defaultEntries('shell').slice(0, 2);
  const raw = JSON.stringify([entries[0], null, { ...entries[0], label: 'duplicate' }, entries[1]]);
  const map = new Map([[key, raw], [oldBackup, 'legacy']]);
  const storage = { getItem: (name: string) => map.get(name) ?? null,
    setItem: (name: string, value: string) => { map.set(name, value); } };
  assert.deepEqual(loadEntries(storage, 'shell'), { entries, damaged: true });
  assert.equal(saveEntries({ ...storage, setItem: () => { throw new Error('full'); } }, 'shell', entries), false);
  assert.equal(map.get(key), raw);
  assert.equal(saveEntries(storage, 'shell', entries), true);
  assert.equal(map.get(backup), raw);
  assert.deepEqual(loadEntries(storage, 'shell'), { entries, damaged: false });
  map.set(key, '[');
  assert.deepEqual(loadEntries(storage, 'shell'), { entries: defaultEntries('shell'), damaged: true });
  assert.equal(saveEntries(storage, 'shell', entries), true);
  assert.equal(map.get(oldBackup), 'legacy');
  assert.equal(map.get(backup), raw);
  assert.equal(map.get(`${backup}:1`), '[');
});

test('key bar buttons show a given name, or the short caption of an unnamed key', () => {
  assert.deepEqual(keyFace({ id: 'a', type: 'key', value: 'shift+tab', label: 'Shift+Tab' }), { text: '⇧Tab', mono: true });
  assert.deepEqual(keyFace({ id: 'b', type: 'key', value: 'ctrl+c', label: 'Ctrl+C' }), { text: '^C', mono: true });
  assert.deepEqual(keyFace({ id: 'c', type: 'key', value: 'ctrl+shift+up', label: 'Ctrl+Shift+↑' }), { text: '^⇧↑', mono: true });
  assert.deepEqual(keyFace({ id: 'd', type: 'key', value: 'alt+left', label: 'Alt+←' }), { text: 'Alt+←', mono: true });
  assert.deepEqual(keyFace({ id: 'e', type: 'key', value: 'ctrl+shift+super+t', label: '팀패널' }), { text: '팀패널', mono: false });
  assert.deepEqual(keyFace({ id: 'f', type: 'action', value: 'app.model.select', label: '모델 선택' }), { text: '모델 선택', mono: false });
  assert.deepEqual(keyFace({ id: 'g', type: 'latch', value: 'ctrl', label: 'Ctrl' }), { text: 'Ctrl', mono: true });
  assert.deepEqual(keyFace({ id: 'h', type: 'key', value: 'esc', label: 'Esc' }), { text: 'Esc', mono: true });
});
