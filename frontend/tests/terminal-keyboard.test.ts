import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cursorHit, piEditorRowHit } from '../src/terminal-keyboard.ts';

const grid = { cols: 20, rows: 16, rect: { left: 20, top: 40, width: 200, height: 240 } };
const cursor = { x: 3, y: 7, visible: true };
const point = (clientX: number, clientY: number) => ({ clientX, clientY });
const visible = (x: number, y: number) => x === 55 && y === 152.5;

test('outside pi, a keyboard tap stays near the visible cursor', () => {
  assert.equal(cursorHit(point(55, 152.5), cursor, grid, visible), true);
  assert.equal(cursorHit(point(64, 164), cursor, grid, visible), true);
  assert.equal(cursorHit(point(66, 152.5), cursor, grid, visible), false);
  assert.equal(cursorHit(point(55, 166), cursor, grid, visible), false);
  assert.equal(cursorHit(point(180, 152.5), cursor, grid, visible), false);
});

test('hidden, out-of-grid, clipped and unlaid-out cursors are not keyboard targets', () => {
  const center = point(55, 152.5);
  assert.equal(cursorHit(center, { ...cursor, visible: false }, grid, visible), false);
  assert.equal(cursorHit(center, { ...cursor, x: -1 }, grid, visible), false);
  assert.equal(cursorHit(center, { ...cursor, y: grid.rows }, grid, visible), false);
  assert.equal(cursorHit(center, cursor, grid, () => false), false);
  assert.equal(cursorHit(center, cursor, { ...grid, rect: { ...grid.rect, height: 0 } }, visible), false);
});

test('pi includes only the caret row and the rows inside nearby editor borders', () => {
  const line = (n: number) => ({ 5: '───── ↑ 2 more ─────', 9: '━'.repeat(grid.cols) })[n as 5 | 9];
  const hit = (n: number) => piEditorRowHit(n, 7, grid.cols, grid.rows, line);
  assert.deepEqual(Array.from({ length: grid.rows }, (_, row) => row).filter(hit), [6, 7, 8]);
  const distant = (n: number) => n === 3 || n === 10 ? '─'.repeat(grid.cols) : undefined;
  assert.equal(piEditorRowHit(8, 7, grid.cols, grid.rows, distant), false);
  const partial = (n: number) => n === 5 ? '─'.repeat(grid.cols - 1) : line(n);
  assert.equal(piEditorRowHit(6, 7, grid.cols, grid.rows, partial), false);
  assert.equal(piEditorRowHit(7, 7, grid.cols, grid.rows, () => undefined), true);
});
