import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deflateSync } from 'node:zlib';
import { assetCost, discardGraphicsAssets, GraphicsInbox, graphicsCompression, graphicsPacketWindow, graphicsPixels, graphicsWindowCapability, graphicsZlibCapability, inflateGraphicsAsset, inflateInputChunk, parseGraphicsFrame, pngMatches, pngSimple, sharesFrameBuffer } from '../src/terminal-graphics.ts';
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

test('graphics feeds the inflater in bounded chunks and restores the same pixels', async () => {
  // Incompressible input keeps the compressed stream large, so chunking is observable.
  let state = 1;
  const pixels = Uint8Array.from({ length: 256 * 1024 }, () => (state = (state * 1103515245 + 12345) >>> 0) >>> 24);
  const compressed = Uint8Array.from(deflateSync(pixels));
  const sizes: number[] = [];
  const Real = globalThis.DecompressionStream;
  globalThis.DecompressionStream = class {
    readable: ReadableStream<Uint8Array<ArrayBuffer>>;
    writable: WritableStream<Uint8Array<ArrayBuffer>>;
    constructor(format: CompressionFormat) {
      const inner = new Real(format);
      const writer = inner.writable.getWriter();
      this.readable = inner.readable;
      this.writable = new WritableStream<Uint8Array<ArrayBuffer>>({
        write(chunk) { sizes.push(chunk.length); return writer.write(chunk); },
        close() { return writer.close(); },
        abort(reason) { return writer.abort(reason); },
      });
    }
  } as unknown as typeof DecompressionStream;
  try {
    assert.deepEqual(await inflateGraphicsAsset(compressed, pixels.length), pixels);
  } finally { globalThis.DecompressionStream = Real; }
  assert.equal(sizes.length, Math.ceil(compressed.length / inflateInputChunk));
  assert.ok(sizes.every(size => size <= inflateInputChunk));
  assert.ok(sizes.length < Math.ceil(compressed.length / 4096), 'larger chunks than the old 4096 bytes');
  // Deflate cannot expand a chunk beyond 1032:1, which must stay within the 30 MiB frame budget.
  assert.ok(inflateInputChunk * 1032 <= 30 * 1024 * 1024);
});

test('graphics keeps the wire buffer only for an uncompressed asset that fills the frame', async () => {
  const big = { id: 'big', width: 64, height: 64, format: 1, byteLength: 64 * 64 * 4 };
  const pixels = Uint8Array.from({ length: big.byteLength }, (_, index) => index);
  const whole = parseGraphicsFrame(packet([big], pixels));
  const entry = whole.images.get('big')!;
  assert.ok(sharesFrameBuffer(entry.asset, entry.bytes));
  const image = await graphicsPixels(entry.asset, entry.bytes);
  assert.equal(image?.bytes.buffer, entry.bytes.buffer, 'no copy of the pixel bytes');
  assert.deepEqual(image?.bytes, pixels);
  // The retained buffer also holds the header and metadata, so the cost is that buffer's size.
  assert.equal(assetCost(entry.asset, entry.bytes), Math.max(64 * 64 * 4, entry.bytes.buffer.byteLength));

  // Two equal assets in one frame must each be copied, so neither pins the other's bytes.
  const pair = parseGraphicsFrame(packet([big, { ...big, id: 'other' }], new Uint8Array(2 * big.byteLength)));
  for (const { asset, bytes } of pair.images.values()) {
    const copied = await graphicsPixels(asset, bytes);
    assert.notEqual(copied?.bytes.buffer, bytes.buffer);
    assert.equal(copied?.bytes.byteLength, asset.byteLength);
    assert.equal(assetCost(asset, bytes), 64 * 64 * 4);
  }
  // A small asset beside a nearly frame-sized one is copied; the large one keeps the frame.
  const small = { id: 'small', width: 2, height: 2, format: 1, byteLength: 16 };
  const mixed = parseGraphicsFrame(packet([big, small], new Uint8Array(big.byteLength + small.byteLength)));
  const smallEntry = mixed.images.get('small')!;
  assert.equal(sharesFrameBuffer(smallEntry.asset, smallEntry.bytes), false);
  assert.notEqual((await graphicsPixels(smallEntry.asset, smallEntry.bytes))?.bytes.buffer, smallEntry.bytes.buffer);
  const bigEntry = mixed.images.get('big')!;
  assert.equal((await graphicsPixels(bigEntry.asset, bigEntry.bytes))?.bytes.buffer, bigEntry.bytes.buffer);
  // Inflated and PNG assets own or decode their own pixels.
  assert.equal(sharesFrameBuffer({ format: 1, encoding: 'zlib' }, new Uint8Array(8)), false);
  assert.equal(sharesFrameBuffer({ format: 2, encoding: undefined }, new Uint8Array(8)), false);
  // RGB keeps its smaller cost model: the retained frame never exceeds the RGBA size.
  const rgb = { id: 'rgb', width: 64, height: 64, format: 0, byteLength: 64 * 64 * 3 };
  const { images: rgbImages } = parseGraphicsFrame(packet([rgb], new Uint8Array(rgb.byteLength)));
  const { asset, bytes } = rgbImages.get('rgb')!;
  assert.equal(assetCost(asset, bytes), 64 * 64 * 4);
});

const red = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAQCAYAAAArij59AAAAFUlEQVR4nGP4z8DwHx9mGFUwkhQAAAl5/wH+h3K7AAAAAElFTkSuQmCC', 'base64');

test('graphics requires PNG dimensions to match IHDR before decode', () => {
  const bytes = red;
  const asset = { ...png, width: 8, height: 16 };
  assert.equal(pngMatches(asset, bytes), true);
  assert.equal(pngMatches(asset, bytes.subarray(0, 24)), false);
  assert.equal(pngMatches({ ...asset, width: 9 }, bytes), false);
});

test('only simple RGB(A) headers and complete IDAT sequences qualify for direct RGBA decoding', () => {
  const idat = red.subarray(33, -12);
  const end = red.subarray(-12);
  const header = red.subarray(0, 33);
  assert.equal(pngSimple(red), true);
  assert.equal(pngSimple(Buffer.concat([header, idat, idat, end])), true);
  for (const [index, value] of [[24, 16], [25, 0], [25, 3], [25, 4], [26, 1], [27, 1], [28, 1]]) {
    const altered = Buffer.from(red);
    altered[index] = value;
    assert.equal(pngSimple(altered), false);
  }
  for (const type of ['gAMA', 'iCCP', 'sRGB', 'tEXt', 'tRNS', 'acTL', 'eXIf', 'IHDR']) {
    const extra = Buffer.alloc(12);
    extra.write(type, 4);
    assert.equal(pngSimple(Buffer.concat([header, idat, extra, end])), false, type);
  }
  const oversized = Buffer.from(red);
  oversized.writeUInt32BE(0xffffffff, 33);
  for (const invalid of [oversized, red.subarray(0, 46), red.subarray(0, -1), Buffer.concat([header, end]),
    Buffer.concat([red, end])]) assert.equal(pngSimple(invalid), false);
});

test('PNG decoder and frame close on errors, and only a size mismatch skips Canvas fallback', async () => {
  const asset = { ...png, width: 8, height: 16, byteLength: red.length };
  const decoder = Object.getOwnPropertyDescriptor(globalThis, 'ImageDecoder');
  const bitmap = Object.getOwnPropertyDescriptor(globalThis, 'createImageBitmap');
  const events: string[] = [];
  let failure: string;
  class Decoder {
    static async isTypeSupported() { return failure !== 'unsupported'; }
    async decode() {
      if (failure === 'decode') throw new Error('decode');
      return { image: { displayWidth: failure === 'size' ? 1 : 8, displayHeight: 16,
        async copyTo() { if (failure === 'copy') throw new Error('copy'); },
        close() { events.push('frame'); } } };
    }
    close() { events.push('decoder'); }
  }
  try {
    Object.defineProperty(globalThis, 'ImageDecoder', { configurable: true, value: Decoder });
    Object.defineProperty(globalThis, 'createImageBitmap', { configurable: true, value: () => {
      events.push('canvas'); throw new Error('unavailable');
    } });
    for (const [cause, expected] of Object.entries({ unsupported: ['canvas'], decode: ['decoder', 'canvas'],
      copy: ['frame', 'decoder', 'canvas'], ignoredFormat: ['frame', 'decoder', 'canvas'], size: ['frame', 'decoder'] })) {
      failure = cause;
      assert.equal(await graphicsPixels(asset, red), undefined);
      assert.deepEqual(events.splice(0), expected, cause);
    }
  } finally {
    if (decoder) Object.defineProperty(globalThis, 'ImageDecoder', decoder); else Reflect.deleteProperty(globalThis, 'ImageDecoder');
    if (bitmap) Object.defineProperty(globalThis, 'createImageBitmap', bitmap); else Reflect.deleteProperty(globalThis, 'createImageBitmap');
  }
});

test('graphics cache keeps visible images and evicts retained assets only under pressure', () => {
  const cache = new Map([['visible', 8], ['retained', 5], ['gone', 3]]);
  const visible = new Set(['visible']);
  const retained = new Set(['retained']);
  assert.deepEqual(discardGraphicsAssets(cache, visible, retained, 16, 1, 1, 14), ['gone']);
  assert.deepEqual(discardGraphicsAssets(cache, visible, retained, 16, 6, 1, 14), ['gone', 'retained']);
  assert.deepEqual(discardGraphicsAssets(cache, visible, retained, 16, 20, 1, 14), ['gone', 'retained']);
});


test('graphics window opt-in is omitted for old gateways', () => {
  const transport = new WebSocketTransport([graphicsZlibCapability]);
  assert.equal(JSON.stringify({ packetWindow: graphicsPacketWindow(transport.supportsGraphicsWindow) }), '{}');
  transport.updateCapabilities([graphicsWindowCapability]);
  assert.equal(JSON.stringify({ packetWindow: graphicsPacketWindow(transport.supportsGraphicsWindow) }), '{"packetWindow":true}');
  transport.updateCapabilities(undefined);
  assert.equal(transport.supportsGraphicsWindow, false);
});

test('graphics applies and ACKs in wire order despite async decoding', async () => {
  const inbox = new GraphicsInbox(true);
  const events: string[] = [];
  let release!: () => void;
  const blocked = new Promise<void>(resolve => { release = resolve; });
  const apply = async (bytes: ArrayBuffer) => {
    const id = new DataView(bytes).getUint32(0);
    if (id === 1) await blocked;
    events.push(`apply ${id}`);
  };
  let finish!: () => void;
  const done = new Promise<void>(resolve => { finish = resolve; });
  const ack = () => { events.push('ack'); if (events.length === 8) finish(); };
  for (let id = 1; id <= 4; id++) {
    const bytes = new ArrayBuffer(4);
    new DataView(bytes).setUint32(0, id);
    inbox.offer(bytes, apply, ack, () => assert.fail('window rejected four packets'));
  }
  assert.deepEqual(events, []);
  release();
  await done;
  assert.deepEqual(events, ['apply 1', 'ack', 'apply 2', 'ack', 'apply 3', 'ack', 'apply 4', 'ack']);
});

test('graphics reconnect drops queued packets and prevents stale ACK', async () => {
  const old = new GraphicsInbox(true);
  let release!: () => void;
  const blocked = new Promise<void>(resolve => { release = resolve; });
  let applied = 0;
  const apply = () => { applied++; return blocked; };
  const unexpected = () => assert.fail('old socket ACKed or overflowed');
  old.offer(new ArrayBuffer(4), apply, unexpected, unexpected);
  old.offer(new ArrayBuffer(4), apply, unexpected, unexpected);
  old.close();
  release();
  await blocked;
  assert.equal(applied, 1);
  const fresh = new GraphicsInbox(true);
  await new Promise<void>(resolve => fresh.offer(new ArrayBuffer(4), async () => { applied++; }, resolve, unexpected));
  assert.equal(applied, 2);
});

test('graphics inbox bounds active plus queued wire bytes and packet count', () => {
  const blocked = () => new Promise<void>(() => {});
  for (const [window, size, capacity] of [[false, 4, 1], [true, 4, 4], [true, 17 * 1024 * 1024, 1]] as const) {
    const inbox = new GraphicsInbox(window);
    const bytes = new ArrayBuffer(size);
    let failures = 0;
    for (let id = 0; id < capacity + 1; id++) inbox.offer(bytes, blocked, () => {}, () => { failures++; });
    assert.equal(failures, 1);
  }
});
