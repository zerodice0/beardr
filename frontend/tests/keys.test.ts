import assert from 'node:assert/strict';
import test from 'node:test';
import { FakeTransport } from '../src/fake-transport.ts';
import { defaultEntries, loadEntries, parseKeybindings, resolveEntry, saveEntries, type KeyEntry } from '../src/keybar-model.ts';
import { parseChord, physicalChord, resolveChord, type Latch } from '../src/keys.ts';

const thinking = { type: 'action', value: 'app.thinking.cycle', id: 'thinking', label: '생각 수준' } as const;
const held = new Set<Latch>();

test('a missing file uses pi defaults, an override sends its first key, and an empty array sends nothing', async () => {
  for (const [hostId, expected] of [['lab', 'shift+tab'], ['review', 'ctrl+shift+x'], ['quiet', null]] as const) {
    const recorded: unknown[] = [];
    const fake = new FakeTransport(input => recorded.push(input));
    const pane = (await fake.listPanes()).find(item => item.host.id === hostId)!;
    const stream = fake.attach(hostId, pane.terminalId, 40, 16, {});
    try {
      const key = resolveEntry(thinking, parseKeybindings(await fake.readKeybindings(hostId)), held);
      if (key.kind === 'disabled') assert.match(key.reason, /빈 목록/);
      else {
        assert.equal(key.kind, 'logical');
        await fake.sendKeys(hostId, pane.paneId, [key.value]);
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
  assert.equal(resolveEntry(thinking, parseKeybindings('{"$schema":"example"}'), held).kind, 'logical');
  for (const value of ['PageUp', '', 'combo+enter', 'Clear', 'ctrl+delete']) {
    assert.equal(resolveEntry(thinking, parseKeybindings(JSON.stringify({ [thinking.value]: value })), held).kind, 'disabled');
  }
  assert.equal(resolveEntry({ ...thinking, value: 'future.action' }, new Map(), held).kind, 'disabled');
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
  assert.equal(resolveChord(parseChord('PageDown')!, true).kind, 'raw');
  assert.equal(resolveChord(parseChord('ctrl+PageDown')!, true).kind, 'disabled');
});

test('ordinary buttons use held modifiers; saved chords and pi actions do not alter the held set', () => {
  const latch = new Set<Latch>(['alt', 'shift']);
  function logical(chord: KeyEntry) {
    if (chord.type === 'latch') throw new Error('expected a key');
    const key = resolveEntry(chord, new Map(), latch);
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
    const raw = resolveEntry(item, new Map(), held);
    assert.equal(raw.kind === 'raw' && raw.value, text);
    const logical = resolveEntry(item, new Map(), new Set<Latch>(['alt']));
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
  assert.deepEqual(loadEntries(storage, 'shell'), edited);
  assert.equal(saveEntries(storage, 'pi', []), true);
  assert.deepEqual(loadEntries(storage, 'pi'), []);
  assert.deepEqual(loadEntries(storage, 'codex'), defaultEntries('codex'));
  assert.equal(saveEntries(undefined, 'pi', edited), false);
});
