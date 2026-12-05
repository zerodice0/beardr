import assert from 'node:assert/strict';
import { test } from 'node:test';
import { discardGraphicsAssets, parseGraphicsFrame, pngMatches } from '../src/terminal-graphics.ts';

function packet(assets: { id: string; width: number; height: number; format: number; byteLength: number }[]) {
  const json = new TextEncoder().encode(JSON.stringify({ assets, visible: true, more: false,
    cols: 80, rows: 24, cellWidth: 10, cellHeight: 17, retained: ['out-of-view'], omitted: [], placements: [] }));
  const data = new ArrayBuffer(4 + json.length + assets.reduce((bytes, a) => bytes + a.byteLength, 0));
  new DataView(data).setUint32(0, json.length, true);
  new Uint8Array(data, 4, json.length).set(json);
  return data;
}

const png = { id: 'png', width: 2048, height: 2048, format: 2, byteLength: 33 };

test('graphics reads the little-endian header and accounts for decoded sizes', () => {
  const { images, scene } = parseGraphicsFrame(packet([png]));
  assert.equal(images.get('png')?.bytes.length, 33);
  assert.deepEqual(scene.retained, ['out-of-view']);
  assert.throws(() => parseGraphicsFrame(packet([png, { ...png, id: 'second' }])), /decoded frame/);
  assert.throws(() => parseGraphicsFrame(packet(Array.from({ length: 65 }, (_, index) =>
    ({ ...png, id: String(index), width: 1, height: 1 })))), /invalid graphics scene/);
  assert.throws(() => parseGraphicsFrame(packet([png]).slice(0, -1)), /invalid graphics asset/);
});

test('graphics accepts the full image budget in addition to the four-byte header and metadata', () => {
  const largest = { ...png, width: 1, height: 1, byteLength: 30 * 1024 * 1024 };
  assert.equal(parseGraphicsFrame(packet([largest])).images.get('png')?.bytes.length, largest.byteLength);
  assert.throws(() => parseGraphicsFrame(packet([{ ...largest, byteLength: largest.byteLength + 1 }])), /metadata size/);
});

test('graphics requires PNG dimensions to match IHDR before decode', () => {
  const bytes = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAQCAYAAAArij59AAAAFUlEQVR4nGP4z8DwHx9mGFUwkhQAAAl5/wH+h3K7AAAAAElFTkSuQmCC', 'base64');
  const asset = { ...png, width: 8, height: 16 };
  assert.equal(pngMatches(asset, bytes), true);
  assert.equal(pngMatches(asset, bytes.subarray(0, 24)), false);
  assert.equal(pngMatches({ ...asset, width: 9 }, bytes), false);
});

test('graphics cache keeps visible images and evicts retained assets only under pressure', () => {
  const cache = new Map([['visible', 8], ['retained', 5], ['gone', 3]]);
  const visible = new Set(['visible']);
  const retained = new Set(['retained']);
  assert.deepEqual(discardGraphicsAssets(cache, visible, retained, 16, 1, 1, 14), ['gone']);
  assert.deepEqual(discardGraphicsAssets(cache, visible, retained, 16, 6, 1, 14), ['gone', 'retained']);
  assert.deepEqual(discardGraphicsAssets(cache, visible, retained, 16, 20, 1, 14), ['gone', 'retained']);
});
