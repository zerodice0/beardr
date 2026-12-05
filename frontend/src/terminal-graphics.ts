import type { IRenderable, Terminal } from '@zerodice0/ghostty-web';

type Graphics = NonNullable<IRenderable['graphics']>;
type Image = NonNullable<ReturnType<Graphics['getPixels']>>;
type Draw = ReturnType<Graphics['getPlacements']>[number];
type Asset = Pick<Image, 'width' | 'height' | 'format'> & { id: string; byteLength: number };
type Placement = Pick<Draw, 'row' | 'col' | 'sourceWidth' | 'sourceHeight' | 'sourceX' | 'sourceY' | 'offsetX' | 'offsetY' | 'z'> & {
  id: string; cols: number; rows: number;
};
type Scene = { visible: boolean; cols: number; rows: number; assets: Asset[]; placements: Placement[]; retained: string[] };
const maxBytes = 16 * 1024 * 1024;
const limit = 4096;

export const graphicsPreference = 'beardr.inline-images.v1';

async function pixels(asset: Asset, bytes: Uint8Array<ArrayBuffer>): Promise<Image | undefined> {
  const { width, height, format } = asset;
  if (![width, height].every(n => Number.isInteger(n) && n > 0 && n <= limit)) return;
  if (format === 0 || format === 1) {
    if (bytes.length === width * height * (3 + format)) return { width, height, format, bytes };
    return;
  }
  if (format !== 2 || width * height * 4 > maxBytes || bytes.length < 24) return;
  // Bound pixel allocation from the PNG's IHDR, not just the transport descriptor.
  const header = new DataView(bytes.buffer, bytes.byteOffset, 24);
  if (header.getUint32(0) !== 0x89504e47 || header.getUint32(4) !== 0x0d0a1a0a ||
      header.getUint32(8) !== 13 || header.getUint32(12) !== 0x49484452 ||
      header.getUint32(16) !== width || header.getUint32(20) !== height) return;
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
export function connectTerminalGraphics(terminal: Terminal, terminalId: string, status: (text: string) => void): () => void {
  const buffer = terminal.wasmTerm;
  if (!buffer) return () => {};
  const original = buffer.graphics;
  const assets = new Map<string, { image: Image; id: number; generation: bigint }>();
  const generations = new Map<number, bigint>();
  const images = new Map<number, Image>();
  let nextId = 0;
  let byteCount = 0;
  let placements: Placement[] = [];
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
          const offsetX = Math.round(p.offsetX * width / 8), offsetY = Math.round(p.offsetY * height / 16);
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
  const ws = new WebSocket(url);
  ws.binaryType = 'arraybuffer';
  let stopped = false;
  const stop = () => {
    if (stopped) return;
    stopped = true;
    ws.close();
    assets.clear();
    images.clear();
    generations.clear();
    Object.defineProperty(buffer, 'graphics', { configurable: true, value: original });
  };
  const failed = () => {
    if (stopped) return;
    stop();
    status('인라인 이미지에 연결하지 못했습니다. 화면 글자는 계속 볼 수 있습니다.');
  };
  status('인라인 이미지 연결 중');
  ws.addEventListener('open', () => ws.send(JSON.stringify({ type: 'graphics-attach', terminalId })));
  ws.addEventListener('close', failed);
  ws.addEventListener('error', failed);
  ws.addEventListener('message', async ({ data }: MessageEvent<unknown>) => {
    if (stopped) return;
    try {
      if (!(data instanceof ArrayBuffer) || data.byteLength < 4 || data.byteLength > maxBytes + 3 * 1024 * 1024) throw new Error('graphics frame size');
      const size = new DataView(data).getUint32(0, true);
      let offset = 4 + size;
      const scene = JSON.parse(new TextDecoder().decode(new Uint8Array(data, 4, size))) as Scene;
      const keep = new Set([...scene.retained, ...scene.placements.map(p => p.id)]);
      for (const [key, asset] of assets) {
        if (keep.has(key)) continue;
        assets.delete(key);
        generations.delete(asset.id);
        images.delete(asset.id);
        byteCount -= asset.image.bytes.length;
      }
      for (const asset of scene.assets) {
        const bytes = new Uint8Array(data, offset, asset.byteLength);
        offset += bytes.byteLength;
        if (!keep.has(asset.id) || assets.has(asset.id) || byteCount + bytes.length > maxBytes) continue;
        const image = await pixels(asset, bytes.slice());
        if (stopped) return;
        if (!image || byteCount + image.bytes.length > maxBytes) continue;
        const id = ++nextId;
        const generation = BigInt(id);
        assets.set(asset.id, { image, id, generation });
        generations.set(id, generation);
        images.set(id, image);
        byteCount += image.bytes.length;
      }
      if (offset !== data.byteLength) throw new Error('graphics frame length');
      placements = scene.visible ? scene.placements : [];
      changed = true;
      status(scene.visible ? '' : 'herdr에서 이 탭을 보고 있을 때만 이미지가 표시됩니다.');
      ws.send('{"type":"graphics-ack"}');
    } catch { failed(); }
  });
  return stop;
}
