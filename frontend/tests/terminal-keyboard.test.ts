import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { cursorHit, piEditorRows } from '../src/terminal-keyboard.ts';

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

type EditorCase = { name: string; cursor: number; cols: number; rows: number;
  lines: Partial<Record<number, string>>; borders: [number, number] | null };
const editorCases: EditorCase[] = JSON.parse(readFileSync(new URL('./fixtures/pi-editor-rows.json', import.meta.url), 'utf8'));

for (const { name, cursor, cols, rows, lines, borders } of editorCases) {
  test(`pi editor rows: ${name}`, () => {
    assert.deepEqual(piEditorRows(cursor, cols, rows, row => lines[row]),
      borders ? { top: borders[0], bottom: borders[1] } : undefined);
  });
}
