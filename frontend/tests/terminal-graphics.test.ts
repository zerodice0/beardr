import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deflateSync } from 'node:zlib';
import { discardGraphicsAssets, graphicsCompression, graphicsZlibCapability, inflateGraphicsAsset, parseGraphicsFrame, pngMatches } from '../src/terminal-graphics.ts';
import { WebSocketTransport } from '../src/web-transport.ts';

type Asset = { id: string; width: number; height: number; format: number; byteLength: number;
  encoding?: string; decodedByteLength?: number };
function packet(assets: Asset[], payload?: Uint8Array) {
  const json = new TextEncoder().encode(JSON.stringify({ assets, visible: true, more: false,
    cols: 80, rows: 24, cellWidth: 10, cellHeight: 17, retained: ['out-of-view'], omitted: [], placements: [] }));
  const data = new ArrayBuffer(4 + json.length + assets.reduce((bytes, a) => bytes + a.byteLength, 0));
  new DataView(data).setUint32(0, json.length, true);
  new Uint8Array(data, 4, json.length).set(json);
  if (payload) new Uint8Array(data, 4 + json.length).set(payload);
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

test('graphics opts in only with a gateway capability and a zlib decoder', () => {
  const transport = new WebSocketTransport();
  assert.equal(graphicsCompression(transport.supportsGraphicsZlib), undefined);
  transport.updateCapabilities([graphicsZlibCapability]);
  assert.equal(graphicsCompression(transport.supportsGraphicsZlib), 'zlib');
  transport.updateCapabilities(['attach-focus']);
  assert.equal(graphicsCompression(transport.supportsGraphicsZlib), undefined);
  const decoder = globalThis.DecompressionStream;
  globalThis.DecompressionStream = undefined as never;
  try { assert.equal(graphicsCompression(true), undefined); }
  finally { globalThis.DecompressionStream = decoder; }
});

test('graphics validates compressed RGB and RGBA before reading and keeps exact pixels', async () => {
  for (const format of [0, 1]) {
    const pixels = new Uint8Array(32 * 32 * (3 + format)).fill(0x7f);
    const compressed = deflateSync(pixels);
    const asset = { id: 'a', width: 32, height: 32, format, byteLength: compressed.length,
      encoding: 'zlib', decodedByteLength: pixels.length };
    const frame = packet([asset], compressed);
    assert.throws(() => parseGraphicsFrame(frame), /encoding/);
    const { bytes } = parseGraphicsFrame(frame, 'zlib').images.get('a')!;
    assert.deepEqual(await inflateGraphicsAsset(bytes, pixels.length), pixels);
    for (const invalid of [{ ...asset, encoding: 'gzip' }, { ...asset, encoding: undefined },
      { ...asset, format: 2 }, { ...asset, decodedByteLength: 1 }, { ...asset, decodedByteLength: undefined },
      { ...asset, width: 4096, height: 4096, decodedByteLength: 4096 ** 2 * (3 + format) }]) {
      assert.throws(() => parseGraphicsFrame(packet([invalid], compressed), 'zlib'), /encoding/);
    }
  }
  const tooMuch = { id: 'a', width: 2560, height: 2048, format: 1, byteLength: 1,
    encoding: 'zlib', decodedByteLength: 2560 * 2048 * 4 };
  assert.throws(() => parseGraphicsFrame(packet([tooMuch, { ...tooMuch, id: 'b' }]), 'zlib'), /decoded frame/);
});

test('graphics rejects compressed output beyond the exact budget and incomplete streams', async () => {
  const compressed = Uint8Array.from(deflateSync(new Uint8Array(1024 * 1024)));
  await assert.rejects(inflateGraphicsAsset(compressed, 4), /exceeds/);
  await assert.rejects(inflateGraphicsAsset(compressed, 1024 * 1024 + 1), /mismatch/);
  await assert.rejects(inflateGraphicsAsset(compressed.subarray(0, -1), 1024 * 1024));
  await assert.rejects(inflateGraphicsAsset(Uint8Array.of(...compressed, 0), 1024 * 1024));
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
