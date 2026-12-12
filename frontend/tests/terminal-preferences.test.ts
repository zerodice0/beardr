import assert from 'node:assert/strict';
import { test } from 'node:test';
import { clampFontSize, loadTerminalPreferences, saveTerminalPreferences } from '../src/terminal-preferences.ts';

test('terminal font size snaps to whole pixels and stays between 10 and 26px', () => {
  assert.deepEqual([-30, 10.25, 17.5, 25.8, 99, NaN].map(clampFontSize), [10, 10, 18, 26, 26, 15]);
});

test('local terminal preferences round-trip and recover from unreadable storage', () => {
  const defaults = { fontSize: 15, keybarCollapsed: false, herdrShortcuts: false };
  const stored = new Map<string, string>();
  const storage = { getItem: (key: string) => stored.get(key) ?? null, setItem: stored.set.bind(stored) };
  assert.deepEqual(loadTerminalPreferences(storage), defaults);
  saveTerminalPreferences(storage, { fontSize: 21, keybarCollapsed: true, herdrShortcuts: true });
  assert.deepEqual(loadTerminalPreferences(storage), { fontSize: 21, keybarCollapsed: true, herdrShortcuts: true });
  const blocked = () => { throw new Error('blocked'); };
  assert.deepEqual(loadTerminalPreferences({ getItem: blocked }), defaults);
  assert.doesNotThrow(() => saveTerminalPreferences({ setItem: blocked }, defaults));
  assert.deepEqual(loadTerminalPreferences({ getItem: () => '{' }), defaults);
  assert.deepEqual(loadTerminalPreferences({ getItem: () => '{"fontSize":"17","keybarCollapsed":"true"}' }), defaults);
  assert.deepEqual(loadTerminalPreferences({ getItem: () => '{"fontSize":18}' }), { fontSize: 18, keybarCollapsed: false, herdrShortcuts: false });
  assert.deepEqual(loadTerminalPreferences({ getItem: () => '{"fontSize":200,"keybarCollapsed":true}' }), { fontSize: 26, keybarCollapsed: true, herdrShortcuts: false });
});
