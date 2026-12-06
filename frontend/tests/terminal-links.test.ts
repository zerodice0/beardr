import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { osc8ConfirmationHost } from '../src/terminal-links.ts';

type LinkCase = { text: string; url: string; confirm: boolean; host: string | null };
const cases: LinkCase[] = JSON.parse(readFileSync(new URL('./fixtures/link-compare-cases.json', import.meta.url), 'utf8'));

for (const { text, url, confirm, host } of cases) {
  test(`OSC 8: ${JSON.stringify(text).replaceAll('\uFEFF', '\\uFEFF')} → ${url}`, () => {
    const actual = osc8ConfirmationHost(text, url);
    assert.equal(actual !== undefined, confirm);
    assert.equal(actual ?? null, host);
  });
}
