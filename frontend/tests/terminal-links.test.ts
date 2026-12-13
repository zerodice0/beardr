import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { localPageAddress, osc8ConfirmationHost } from '../src/terminal-links.ts';

type LinkCase = { text: string; url: string; confirm: boolean; host: string | null };
const cases: LinkCase[] = JSON.parse(readFileSync(new URL('./fixtures/link-compare-cases.json', import.meta.url), 'utf8'));

for (const { text, url, confirm, host } of cases) {
  test(`OSC 8: ${JSON.stringify(text).replaceAll('\uFEFF', '\\uFEFF')} → ${url}`, () => {
    const actual = osc8ConfirmationHost(text, url);
    assert.equal(actual !== undefined, confirm);
    assert.equal(actual ?? null, host);
  });
}


test('localhost pages keep the path and ticket in a different HTTPS origin’s fragment', () => {
  const link = new URL('http://[::1]:5173/p?q=1#title');
  const ticket = 'a'.repeat(64);
  const origin = 'https://pc.tail.ts.net';
  assert.equal(localPageAddress(origin, link, 8443, ticket), `${origin}:8443/.beardr/open#${ticket}/p?q=1#title`);
  assert.equal(localPageAddress(origin, link, 443, ticket), undefined);
  assert.equal(localPageAddress(origin, link, 8443, 'bad'), undefined);
  assert.equal(localPageAddress('https://pc.example', link, 8443, ticket), undefined);
});
