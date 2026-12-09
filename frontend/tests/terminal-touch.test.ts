import assert from 'node:assert/strict';
import { test } from 'node:test';
import { touchClickReport } from '../src/terminal-touch.ts';

const grid = { rect: { left: 12, top: 30, width: 100, height: 60 }, cols: 10, rows: 4 };

test('a touch click pairs one-based SGR press and release at the same cell', () => {
  assert.equal(touchClickReport({ clientX: 32, clientY: 45 }, grid), '\x1b[<0;3;2M\x1b[<0;3;2m');
});

test('touch click coordinates clamp to the visible grid', () => {
  assert.equal(touchClickReport({ clientX: 11, clientY: 0 }, grid), '\x1b[<0;1;1M\x1b[<0;1;1m');
  assert.equal(touchClickReport({ clientX: 130, clientY: 99 }, grid), '\x1b[<0;10;4M\x1b[<0;10;4m');
});

test('a collapsed canvas or an empty grid cannot produce a click', () => {
  const point = { clientX: 40, clientY: 40 };
  assert.equal(touchClickReport(point, { ...grid, rect: { ...grid.rect, width: 0 } }), undefined);
  assert.equal(touchClickReport(point, { ...grid, rows: 0 }), undefined);
});
