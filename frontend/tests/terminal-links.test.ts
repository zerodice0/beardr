import assert from 'node:assert/strict';
import test from 'node:test';
import { osc8ConfirmationHost } from '../src/terminal-links.ts';

const cases = [
  ['same URL', 'https://docs.test/guide', 'https://docs.test/guide', undefined],
  ['trim spaces and normalize case', '  HTTPS://DOCS.TEST/Guide  ', 'https://docs.test/Guide', undefined],
  ['ignore one trailing slash', 'https://docs.test/guide/', 'https://docs.test/guide', undefined],
  ['preserve an extra slash', 'https://docs.test/guide//', 'https://docs.test/guide', 'docs.test'],
  ['assume https without a scheme', 'docs.test/guide', 'https://docs.test/guide', undefined],
  ['recognize a colon before a port', 'docs.test:8443/guide', 'https://docs.test:8443/guide', undefined],
  ['keep the scheme significant', 'docs.test/guide', 'http://docs.test/guide', 'docs.test'],
  ['different host', 'https://docs.test/guide', 'https://other.test/guide', 'other.test'],
  ['different path', 'https://docs.test/Guide', 'https://docs.test/guide', 'docs.test'],
  ['different query', 'https://docs.test/?id=1', 'https://docs.test/?id=2', 'docs.test'],
  ['different fragment', 'https://docs.test/#one', 'https://docs.test/#two', 'docs.test'],
  ['not a URL', 'Open the docs', 'https://docs.test/guide', 'docs.test'],
  ['show the host in ASCII', 'https://docs.test/guide', 'https://bücher.test/guide', 'xn--bcher-kva.test'],
  ['recognize the Unicode form of an ASCII host', 'bücher.test/guide', 'https://xn--bcher-kva.test/guide', undefined],
  ['report the destination host, not userinfo', 'https://docs.test/guide', 'https://docs.test@other.test/guide', 'other.test'],
] as const;

for (const [name, label, target, expected] of cases) {
  test(`OSC 8: ${name}`, () => assert.equal(osc8ConfirmationHost(label, target), expected));
}
