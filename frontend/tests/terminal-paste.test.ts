import assert from 'node:assert/strict';
import { test } from 'node:test';
import { clipboardMedia, isCompanionPaste } from '../src/terminal-paste.ts';

const png = new File(['image'], 'sample.png', { type: 'image/png' });
const text = new File(['text'], 'sample.txt', { type: 'text/plain' });

function transfer(items: Partial<DataTransferItem>[], files: File[]) {
  return { items, files } as unknown as Pick<DataTransfer, 'items' | 'files'>;
}

test('clipboard images prefer a usable file item and fall back to the file list', () => {
  assert.equal(clipboardMedia(null), undefined);
  assert.equal(clipboardMedia(transfer([{ kind: 'string', type: 'image/png' }], [text])), undefined);
  assert.equal(clipboardMedia(transfer([{ kind: 'file', type: 'image/png', getAsFile: () => png }], [])), png);
  assert.equal(clipboardMedia(transfer([{ kind: 'file', type: 'image/png', getAsFile: () => null }], [text, png])), png);
});

test('only matching clipboard companions from the other event source are suppressed', () => {
  const previous = { source: 'paste', at: 0, text: 'caption', image: png } as const;
  const next = { ...previous, source: 'beforeinput', at: 10 } as const;
  assert.equal(isCompanionPaste(previous, next), true);
  assert.equal(isCompanionPaste(next, { ...previous, at: 20 }), true);
  assert.equal(isCompanionPaste(previous, { ...next, image: undefined }), true);
  assert.equal(isCompanionPaste(previous, { ...next, image: undefined, text: '' }), true);
  assert.equal(isCompanionPaste(previous, { ...next, image: undefined, text: 'different' }), false);
  assert.equal(isCompanionPaste(previous, { ...next, image: { type: 'image/png', size: 42 } }), false);
  assert.equal(isCompanionPaste(previous, { ...next, at: 100 }), false);
  assert.equal(isCompanionPaste(previous, { ...next, source: 'paste' }), false);
  assert.equal(isCompanionPaste({ ...previous, image: undefined }, { ...next, image: undefined }), true);
  assert.equal(isCompanionPaste({ ...previous, image: undefined }, next), false);
});
