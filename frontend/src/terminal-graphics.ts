import type { IRenderable, Terminal } from '@zerodice0/ghostty-web';
import type { PaneInfo } from './transport.ts';

type Graphics = NonNullable<IRenderable['graphics']>;
type Image = NonNullable<ReturnType<Graphics['getPixels']>>;
type Draw = ReturnType<Graphics['getPlacements']>[number];
type Asset = Pick<Image, 'width' | 'height' | 'format'> & {
  id: string; byteLength: number; encoding?: 'zlib'; decodedByteLength?: number;
};
type Placement = Pick<Draw, 'row' | 'col' | 'sourceWidth' | 'sourceHeight' | 'sourceX' | 'sourceY' | 'offsetX' | 'offsetY' | 'z'> & {
  id: string; cols: number; rows: number;
};
type Scene = { visible: boolean; cols: number; rows: number; cellWidth: number; cellHeight: number;
  assets: Asset[]; placements: Placement[]; retained: string[]; omitted: string[]; more: boolean };
const frameBytes = 30 * 1024 * 1024;
const cacheBytes = 64 * 1024 * 1024;
const metadataBytes = 3 * 1024 * 1024;
const maxWireBytes = 4 + frameBytes + metadataBytes;
const frameAssets = 64;
const limit = 4096;
const maxCacheAssets = 256;

export const graphicsZlibCapability = 'graphics-zlib';
export const graphicsWindowCapability = 'graphics-window';

export function graphicsPacketWindow(supported: boolean): true | undefined {
  // Older gateways reject unrecognized fields in graphics-attach.
  return supported ? true : undefined;
}

/** One consumer per socket; async PNG decoding/inflation must not reorder scenes. */
export class GraphicsInbox {
  private packets: ArrayBuffer[] = [];
  private active = false;
  private closed = false;
  private bytes = 0;
  private limit: number;

  constructor(window: boolean) { this.limit = window ? 4 : 1; }

  close() {
    this.closed = true;
    this.packets = [];
    this.bytes = 0;
  }

  offer(data: unknown, apply: (data: ArrayBuffer) => Promise<void>, ack: () => void, fail: () => void) {
    if (this.closed) return;
    if (!(data instanceof ArrayBuffer) || data.byteLength < 4 || data.byteLength > maxWireBytes - this.bytes ||
        this.packets.length + Number(this.active) >= this.limit) {
      this.close();
      fail();
      return;
    }
    this.bytes += data.byteLength;
    this.packets.push(data);
    if (!this.active) void this.consume(apply, ack, fail);
  }

  private async consume(apply: (data: ArrayBuffer) => Promise<void>, ack: () => void, fail: () => void) {
    this.active = true;
    try {
      while (!this.closed) {
        const data = this.packets.shift();
        if (!data) break;
        await apply(data);
        if (this.closed) break;
        this.bytes -= data.byteLength;
        ack();
      }
    } catch {
      if (!this.closed) { this.close(); fail(); }
    } finally { this.active = false; }
  }
}

export const graphicsPreference = 'beardr.inline-images.v1';

export function graphicsCompression(supported: boolean): 'zlib' | undefined {
  if (supported && typeof DecompressionStream === 'function') {
    try { new DecompressionStream('deflate'); return 'zlib'; } catch { /* No zlib support. */ }
  }
}
export const graphicsReplaced = '다른 창이나 기기에서 인라인 이미지를 사용 중입니다. 이 창을 다시 보거나 터미널을 조작하면 자동으로 가져옵니다.';
export type GraphicsViewer = { id: string; replaced?: boolean };

function int(n: unknown, min: number, max: number): n is number {
  return typeof n === 'number' && Number.isInteger(n) && n >= min && n <= max;
}
const key = (id: unknown): id is string => typeof id === 'string' && id.length > 0 && id.length <= 128;
const rgbaSize = ({ width, height }: Pick<Asset, 'width' | 'height'>) => width * height * 4;

export function pngMatches(asset: Asset, bytes: Uint8Array): boolean {
  if (bytes.length < 33) return false;
  const header = new DataView(bytes.buffer, bytes.byteOffset, 24);
  return header.getUint32(0) === 0x89504e47 && header.getUint32(4) === 0x0d0a1a0a &&
    header.getUint32(8) === 13 && header.getUint32(12) === 0x49484452 &&
    header.getUint32(16) === asset.width && header.getUint32(20) === asset.height;
}

/** After pngMatches, only allow non-interlaced 8-bit RGB(A) without ancillary chunks.
 * Color metadata such as gAMA can change the RGBA values relative to Canvas. */
export function pngSimple(bytes: Uint8Array): boolean {
  if (bytes[24] !== 8 || (bytes[25] !== 2 && bytes[25] !== 6) || bytes[26] || bytes[27] || bytes[28]) return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let offset = 33;
  while (offset + 12 <= bytes.length) {
    const length = view.getUint32(offset);
    const type = view.getUint32(offset + 4);
    if (type === 0x49454e44) return offset > 33 && length === 0 && offset + 12 === bytes.length; // IEND
    if (type !== 0x49444154 || length > bytes.length - offset - 12) return false; // IDAT
    offset += length + 12;
  }
  return false;
}

export function parseGraphicsFrame(data: unknown, compression?: 'zlib') {
  if (!(data instanceof ArrayBuffer) || data.byteLength < 4 || data.byteLength > maxWireBytes) {
    throw new Error('graphics frame size');
  }
  const size = new DataView(data).getUint32(0, true);
  if (size > metadataBytes || size > data.byteLength - 4 || data.byteLength - 4 - size > frameBytes) {
    throw new Error('graphics metadata size');
  }
  const scene = JSON.parse(new TextDecoder().decode(new Uint8Array(data, 4, size))) as Scene;
  if (!scene || !Array.isArray(scene.assets) || scene.assets.length > frameAssets ||
      !Array.isArray(scene.placements) || scene.placements.length > limit ||
      !Array.isArray(scene.retained) || scene.retained.length > limit || !scene.retained.every(key) ||
      !Array.isArray(scene.omitted) || scene.omitted.length > limit || !scene.omitted.every(key) ||
      typeof scene.visible !== 'boolean' || typeof scene.more !== 'boolean' || !int(scene.cols, 0, 1000) || !int(scene.rows, 0, 600) ||
      !int(scene.cellWidth, 0, 256) || !int(scene.cellHeight, 0, 256)) throw new Error('invalid graphics scene');
  for (const p of scene.placements) {
    if (!p || !key(p.id) || !int(p.col, 0, scene.cols - 1) || !int(p.row, 0, scene.rows - 1) ||
        !int(p.cols, 1, scene.cols - p.col) || !int(p.rows, 1, scene.rows - p.row) ||
        !int(p.sourceX, 0, limit - 1) || !int(p.sourceY, 0, limit - 1) ||
        !int(p.sourceWidth, 1, limit - p.sourceX) || !int(p.sourceHeight, 1, limit - p.sourceY) ||
        !int(p.offsetX, 0, scene.cellWidth - 1) || !int(p.offsetY, 0, scene.cellHeight - 1) ||
        !int(p.z, -2147483648, 2147483647)) throw new Error('invalid graphics placement');
  }
  let offset = 4 + size, decoded = 0;
  const images = new Map<string, { asset: Asset; bytes: Uint8Array<ArrayBuffer> }>();
  for (const asset of scene.assets) {
    if (!asset || !key(asset.id) || images.has(asset.id) || !int(asset.width, 1, limit) ||
        !int(asset.height, 1, limit) || !int(asset.format, 0, 2) || !int(asset.byteLength, 1, data.byteLength - offset)) {
      throw new Error('invalid graphics asset');
    }
    const expected = asset.width * asset.height * (3 + asset.format);
    if (asset.encoding !== undefined || asset.decodedByteLength !== undefined) {
      if (compression !== 'zlib' || asset.encoding !== 'zlib' || asset.format === 2 ||
          !int(asset.decodedByteLength, 1, frameBytes) || asset.decodedByteLength !== expected) {
        throw new Error('invalid graphics encoding');
      }
    } else if (asset.format < 2 && asset.byteLength !== expected) {
      throw new Error('invalid graphics asset length');
    }
    decoded += rgbaSize(asset);
    if (decoded > frameBytes) throw new Error('graphics decoded frame size');
    images.set(asset.id, { asset, bytes: new Uint8Array(data, offset, asset.byteLength) });
    offset += asset.byteLength;
  }
  if (offset !== data.byteLength) throw new Error('graphics frame length');
  return { scene, images };
}

// Deflate expands at most 1032:1, so one input chunk of this size cannot make the decoder
// buffer more than the 30 MiB frame budget before the output check below sees it.
export const inflateInputChunk = 16 * 1024;

// Called only after the complete frame's declared and dimension-derived sizes are bounded.
export async function inflateGraphicsAsset(bytes: Uint8Array<ArrayBuffer>, length: number) {
  let offset = 0;
  const input = new ReadableStream<Uint8Array<ArrayBuffer>>({
    pull(controller) {
      // Limit how much output a single input chunk can make the decoder buffer.
      const end = Math.min(bytes.length, offset + inflateInputChunk);
      controller.enqueue(bytes.subarray(offset, end));
      offset = end;
      if (offset === bytes.length) controller.close();
    },
  });
  const reader = input.pipeThrough(new DecompressionStream('deflate')).getReader();
  const output = new Uint8Array(length);
  let written = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      if (value.length > length - written) throw new Error('graphics zlib output exceeds declared length');
      output.set(value, written);
      written += value.length;
    }
    if (written !== length) throw new Error('graphics zlib output length mismatch');
    return output;
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

export function discardGraphicsAssets(cache: ReadonlyMap<string, number>, visible: ReadonlySet<string>,
  retained: ReadonlySet<string>, bytes: number, incoming: number, added: number, budget = cacheBytes): string[] {
  const discard: string[] = [];
  let count = cache.size;
  for (const [id, size] of cache) {
    if (!visible.has(id) && !retained.has(id)) { discard.push(id); bytes -= size; count--; }
  }
  for (const [id, size] of cache) {
    if (bytes + incoming <= budget && count + added <= maxCacheAssets) break;
    if (!visible.has(id) && retained.has(id)) { discard.push(id); bytes -= size; count--; }
  }
  return discard;
}

/**
 * An uncompressed RGB/RGBA asset that fills nearly the whole wire frame can keep the frame's
 * buffer instead of a copy. Anything smaller is copied so a small asset never pins a large frame.
 */
export function sharesFrameBuffer(asset: Pick<Asset, 'format' | 'encoding'>, bytes: Uint8Array): boolean {
  return asset.format !== 2 && asset.encoding === undefined && bytes.byteLength * 8 >= bytes.buffer.byteLength * 7;
}

/** Cache cost of an asset: its RGBA size, or the frame buffer it keeps alive when that is larger. */
export function assetCost(asset: Asset, bytes: Uint8Array): number {
  return sharesFrameBuffer(asset, bytes) ? Math.max(rgbaSize(asset), bytes.buffer.byteLength) : rgbaSize(asset);
}

export async function graphicsPixels(asset: Asset, bytes: Uint8Array<ArrayBuffer>): Promise<Image | undefined> {
  const { width, height, format } = asset;
  if (format !== 2) {
    return { width, height, format, bytes: asset.encoding || sharesFrameBuffer(asset, bytes) ? bytes : bytes.slice() };
  }
  // Both the advertised and IHDR sizes must fit before asking Chromium to decode.
  if (!pngMatches(asset, bytes)) return;
  try {
    if (typeof ImageDecoder === 'function' && pngSimple(bytes) && await ImageDecoder.isTypeSupported('image/png')) {
      const decoder = new ImageDecoder({ type: 'image/png', data: bytes });
      try {
        const { image } = await decoder.decode();
        try {
          if (image.displayWidth !== width || image.displayHeight !== height) return;
          const pixels = new Uint8Array(rgbaSize(asset));
          // Older copyTo implementations silently ignore format and may return BGRA.
          let converted = false;
          await image.copyTo(pixels, { get format() { converted = true; return 'RGBA' as const; } });
          if (converted) return { width, height, format: 1, bytes: pixels };
        } finally { image.close(); }
      } finally { decoder.close(); }
    }
  } catch { /* Unsupported decoder or conversion: let the Canvas path decide. */ }
  try {
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
    try {
      if (bitmap.width !== width || bitmap.height !== height) return;
      const surface = document.createElement('canvas');
      surface.width = width;
      surface.height = height;
      const ctx = surface.getContext('2d', { willReadFrequently: true });
      if (!ctx) return;
      ctx.drawImage(bitmap, 0, 0);
      return { width, height, format: 1, bytes: new Uint8Array(ctx.getImageData(0, 0, width, height).data.buffer) };
    } finally { bitmap.close(); }
  } catch { /* Invalid or unsupported PNG: leave terminal text usable. */ }
}

/** Supplies the pinned ghostty-web renderer with a pane's external graphics only. */
export function connectTerminalGraphics(terminal: Terminal, pane: Pick<PaneInfo, 'host' | 'terminalId'>,
  viewer: GraphicsViewer, status: (text: string) => void, supportsZlib: () => boolean,
  supportsWindow: () => boolean): { stop(): void; refresh(): void } {
  const { host: { id: hostId }, terminalId } = pane;
  const buffer = terminal.wasmTerm;
  if (!buffer) return { stop() {}, refresh() {} };
  const original = buffer.graphics;
  const assets = new Map<string, { image: Image; id: number; generation: bigint; cost: number }>();
  const generations = new Map<number, bigint>();
  const images = new Map<number, Image>();
  let nextId = 0;
  let byteCount = 0;
  let placements: Placement[] = [];
  let cellWidth = 1, cellHeight = 1;
  let width = 0, height = 0, history = -1;
  let changed = true;
  let draws: Draw[] = [];
  const source: Graphics = {
    prepare(w, h) {
      if (width !== w || height !== h) { width = w; height = h; changed = true; }
    },
    getPlacements(historyRows) {
      if (history !== historyRows || changed) {
        history = historyRows;
        changed = false;
        draws = [];
        for (const p of placements) {
          const asset = assets.get(p.id);
          if (!asset) continue;
          const offsetX = Math.round(p.offsetX * width / cellWidth), offsetY = Math.round(p.offsetY * height / cellHeight);
          draws.push({ ...p, id: asset.id, generation: asset.generation, row: p.row + historyRows, offsetX, offsetY,
            width: p.cols * width, height: p.rows * height });
        }
        draws.sort((a, b) => a.z - b.z);
      }
      return draws;
    },
    getPixels: id => images.get(id),
    getImageGeneration: id => generations.get(id),
    getMaxDimension: () => limit,
    rememberBitmapFailure() { /* The renderer caches bitmap failures by generation. */ },
  };
  Object.defineProperty(buffer, 'graphics', { configurable: true, value: source });
  const url = new URL('/api/graphics', location.href);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  let ws: WebSocket | undefined;
  let inbox: GraphicsInbox | undefined;
  let stopped = false;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let resize: ReturnType<typeof setTimeout> | undefined;
  let delay = 250;
  let sentGeometry = '';
  // A cached asset can become visible after eviction while herdr still considers
  // it delivered. Remember what was lost (not just what has not arrived yet).
  const forgotten = new Set<string>();
  const retried = new Set<string>();
  const rejected = new Set<string>();
  const forgetScene = () => {
    assets.clear();
    images.clear();
    generations.clear();
    forgotten.clear();
    rejected.clear();
    byteCount = 0;
    placements = [];
    changed = true;
  };
  const stop = () => {
    if (stopped) return;
    stopped = true;
    clearTimeout(retry);
    clearTimeout(resize);
    inbox?.close();
    inbox = undefined;
    ws?.close();
    ws = undefined;
    forgetScene();
    Object.defineProperty(buffer, 'graphics', { configurable: true, value: original });
  };
  const geometry = () => {
    const metrics = terminal.renderer?.getMetrics();
    return { cols: terminal.cols, rows: terminal.rows,
      cellWidth: Math.max(1, Math.round(metrics?.width ?? 8)), cellHeight: Math.max(1, Math.round(metrics?.height ?? 16)) };
  };
  const refresh = () => {
    clearTimeout(resize);
    resize = setTimeout(() => {
      const next = geometry();
      const signature = JSON.stringify(next);
      if (ws?.readyState !== WebSocket.OPEN || signature === sentGeometry) return;
      ws.send(JSON.stringify({ type: 'graphics-resize', geometry: next }));
      sentGeometry = signature;
    }, 120);
  };
  function reconnect(socket: WebSocket, replaced = false) {
    if (stopped || ws !== socket) return;
    ws = undefined;
    inbox?.close();
    inbox = undefined;
    socket.close();
    forgetScene();
    if (replaced) {
      viewer.replaced = true;
      status(graphicsReplaced);
      return;
    }
    status('인라인 이미지에 다시 연결하는 중입니다. 화면 글자는 계속 볼 수 있습니다.');
    retry = setTimeout(open, delay);
    delay = Math.min(delay * 2, 8000);
  }
  function open() {
    if (stopped) return;
    const socket = ws = new WebSocket(url);
    let assetCompression: 'zlib' | undefined;
    socket.binaryType = 'arraybuffer';
    socket.addEventListener('open', () => {
      if (ws !== socket) return;
      const next = geometry();
      sentGeometry = JSON.stringify(next);
      assetCompression = graphicsCompression(supportsZlib());
      const packetWindow = graphicsPacketWindow(supportsWindow());
      inbox = new GraphicsInbox(packetWindow === true);
      socket.send(JSON.stringify({ type: 'graphics-attach', hostId, terminalId, viewerId: viewer.id, geometry: next,
        assetCompression, packetWindow }));
    });
    socket.addEventListener('close', event => reconnect(socket, event.code === 4001));
    const apply = async (data: ArrayBuffer) => {
      const { scene, images: incoming } = parseGraphicsFrame(data, assetCompression);
      for (const entry of incoming.values()) {
        if (entry.asset.decodedByteLength === undefined) continue;
        entry.bytes = await inflateGraphicsAsset(entry.bytes, entry.asset.decodedByteLength);
        if (stopped || ws !== socket) return;
      }
      const visible = new Set(scene.placements.map(p => p.id));
      const retained = new Set(scene.retained);
      const live = (id: string) => visible.has(id) || retained.has(id);
      for (const set of [forgotten, rejected, retried]) for (const id of set) if (!live(id)) set.delete(id);
      for (const id of scene.omitted) if (live(id)) forgotten.add(id);
      const additions = [...incoming.values()]
        .filter(({ asset }) => visible.has(asset.id) && !assets.has(asset.id) && !rejected.has(asset.id));
      const cache = new Map([...assets].map(([id, entry]) => [id, entry.cost]));
      const cost = additions.reduce((total, { asset, bytes }) => total + assetCost(asset, bytes), 0);
      for (const id of discardGraphicsAssets(cache, visible, retained, byteCount, cost, additions.length)) {
        const entry = assets.get(id)!;
        assets.delete(id);
        images.delete(entry.id);
        generations.delete(entry.id);
        byteCount -= cache.get(id)!;
        if (retained.has(id)) forgotten.add(id);
      }
      for (const { asset, bytes } of additions) {
        const cost = assetCost(asset, bytes);
        if (byteCount + cost > cacheBytes || assets.size >= maxCacheAssets) { forgotten.add(asset.id); continue; }
        const image = await graphicsPixels(asset, bytes);
        if (stopped || ws !== socket) return;
        if (!image) { rejected.add(asset.id); continue; }
        forgotten.delete(asset.id);
        retried.delete(asset.id);
        const id = ++nextId;
        const generation = BigInt(id);
        assets.set(asset.id, { image, id, generation, cost });
        generations.set(id, generation);
        images.set(id, image);
        byteCount += cost;
      }
      for (const id of incoming.keys()) if (retained.has(id) && !visible.has(id) && !assets.has(id)) forgotten.add(id);
      cellWidth = scene.cellWidth || 1;
      cellHeight = scene.cellHeight || 1;
      placements = scene.visible ? scene.placements : [];
      changed = true;
      const missing = [...visible].filter(id => !assets.has(id) && !rejected.has(id) && forgotten.has(id));
      const recoverable = missing.filter(id => !retried.has(id));
      if (!scene.more && recoverable.length) {
        for (const id of recoverable) retried.add(id);
        reconnect(socket);
        return;
      }
      delay = 250;
      const requested = geometry();
      status(!scene.visible ? '선택한 pane이 herdr에서 표시 중인 탭에 없어 이미지가 보이지 않습니다. 필요하면 herdr에서 해당 탭을 열어 주세요.' :
        missing.length || [...visible].some(id => rejected.has(id)) ? '메모리 한도 또는 이미지 형식 때문에 일부 이미지를 표시할 수 없습니다.' :
        scene.cols < requested.cols || scene.rows < requested.rows ? 'herdr의 pane 표시 영역을 벗어난 이미지는 잘릴 수 있습니다.' : '');
    };
    const ack = () => socket.send('{"type":"graphics-ack"}');
    const fail = () => reconnect(socket);
    socket.addEventListener('message', ({ data }: MessageEvent<unknown>) => {
      if (stopped || ws !== socket || typeof data === 'string') return;
      inbox?.offer(data, apply, ack, fail);
    });
  }
  status('인라인 이미지 연결 중');
  open();
  return { stop, refresh };
}
