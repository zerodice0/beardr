import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { chmod, mkdir, readFile, readdir, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { request as httpsRequest } from 'node:https';
import { createServer } from 'node:net';
import { dirname, join } from 'node:path';
import { connect as connectTls } from 'node:tls';
import { fileURLToPath } from 'node:url';
import { setTimeout as pause } from 'node:timers/promises';
import { crc32, deflateSync } from 'node:zlib';
import { chromium, type Browser, type Page } from 'playwright';
import { ModuleKind, ScriptTarget, transpileModule } from 'typescript';
import { withGateway } from './gateway-fixture.ts';
import { paneSizeProbe, show, startShellClient, trackConnections, visibilityLifecycle } from './gateway-visibility-browser.ts';
import { closeSettings, openSettings } from './sidebar-browser.ts';
import { graphicsPreference, graphicsReplaced } from '../src/terminal-graphics.ts';
import type { PaneInfo } from '../src/transport.ts';

const evidence = fileURLToPath(new URL('../../spike/output/images/', import.meta.url));
const red = 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAQCAYAAAArij59AAAAFUlEQVR4nGP4z8DwHx9mGFUwkhQAAAl5/wH+h3K7AAAAAElFTkSuQmCC';
const green = 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAQCAYAAAArij59AAAAEUlEQVR4nGNg+E8AjioYSQoAier/AdNeNK4AAAAASUVORK5CYII=';
// This text marker stays above the renderer's minimum contrast on the terminal background.
const textBlue = [96, 160, 255] as const;

async function until(check: () => Promise<boolean>, message: string) {
  for (let i = 0; i < 45; i++) {
    if (await check()) return;
    await pause(100);
  }
  assert.fail(message);
}

async function noPong(origin: string, terminalId: string) {
  const host = `owner.${origin}`;
  const socket = connectTls({ host: '127.0.0.1', port: Number(origin.split(':')[1]), servername: host.split(':')[0], rejectUnauthorized: false });
  const send = (text: object) => {
    const data = Buffer.from(JSON.stringify(text));
    const mask = randomBytes(4);
    const header = data.length < 126 ? Buffer.from([0x81, 0x80 | data.length]) : Buffer.from([0x81, 0xfe, data.length >> 8, data.length & 255]);
    socket.write(Buffer.concat([header, mask, data.map((byte, index) => byte ^ mask[index % 4])]));
  };
  let ping = 0, acks = 0, ended = '', didAttach = false;
  let deadline: ReturnType<typeof setTimeout> | undefined;
  try {
    await new Promise<void>((resolve, reject) => {
      deadline = setTimeout(() => reject(new Error('Graphics socket stayed open without pong')), 19_000);
      socket.once('error', reject);
      socket.once('end', resolve);
      socket.once('secureConnect', () => socket.write(`GET /api/graphics HTTP/1.1\r\nHost: ${host}\r\nOrigin: https://${host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: ${randomBytes(16).toString('base64')}\r\n\r\n`));
      let pending = Buffer.alloc(0);
      socket.on('data', bytes => {
        pending = Buffer.concat([pending, bytes]);
        if (!didAttach) {
          const end = pending.indexOf('\r\n\r\n');
          if (end < 0) return;
          const headers = pending.toString('ascii', 0, end);
          if (!headers.startsWith('HTTP/1.1 101')) return reject(new Error(headers));
          pending = pending.subarray(end + 4);
          didAttach = true;
          send({ type: 'graphics-attach', terminalId, geometry: { cols: 20, rows: 15, cellWidth: 10, cellHeight: 17 } });
        }
        while (pending.length >= 2) {
          const opcode = pending[0] & 15, marker = pending[1] & 127;
          const header = marker < 126 ? 2 : marker === 126 ? 4 : 10;
          if (pending.length < header) return;
          const size = header === 2 ? marker : header === 4 ? pending.readUInt16BE(2) : Number(pending.readBigUInt64BE(2));
          if (pending.length < header + size) return;
          const data = pending.subarray(header, header + size);
          pending = pending.subarray(header + size);
          if (opcode === 2) { send({ type: 'graphics-ack' }); acks++; }
          if (opcode === 9) ping = Date.now(); // Deliberately omit pong while still acknowledging scenes.
          if (opcode === 1) ended = data.toString();
          if (opcode === 8) return resolve();
        }
      });
    });
    assert.ok(acks > 0, 'The test must acknowledge at least one scene');
    assert.ok(ping && Date.now() - ping >= 4500 && Date.now() - ping < 8000, 'Expected the pong deadline, not the ACK timeout');
    assert.ok(ended.includes('unavailable'), ended);
  } finally { clearTimeout(deadline); socket.destroy(); }
}

function colors(page: Page) {
  return page.locator('#terminal canvas').first().evaluate((el: HTMLCanvasElement, [markerRed, markerGreen, markerBlue]) => {
    const { data } = el.getContext('2d')!.getImageData(0, 0, el.width, el.height);
    const result = { red: 0, green: 0, blue: 0, greenBottom: -1, x: -1, y: -1, inkInRed: 0, inkInGreen: 0 };
    const bounds = Array.from({ length: 2 }, () => [Infinity, Infinity, -1, -1]);
    for (let i = 0; i < data.length; i += 4) {
      const [r, g, b] = [data[i], data[i + 1], data[i + 2]];
      const red = r > 245 && g < 10 && b < 10;
      const green = r < 10 && g > 245 && b < 10;
      if (Math.abs(r - markerRed) < 8 && Math.abs(g - markerGreen) < 8 && Math.abs(b - markerBlue) < 8) result.blue++;
      if (!red && !green) continue;
      const x = (i / 4) % el.width, y = Math.floor(i / 4 / el.width);
      const box = bounds[red ? 0 : 1];
      box[0] = Math.min(box[0], x); box[1] = Math.min(box[1], y);
      box[2] = Math.max(box[2], x); box[3] = Math.max(box[3], y);
      if (red) { result.red++; result.x = box[0]; result.y = box[1]; } else { result.green++; result.greenBottom = box[3]; }
    }
    for (const [index, [left, top, right, bottom]] of bounds.entries()) {
      for (let y = top; y <= bottom; y++) for (let x = left; x <= right; x++) {
        const i = (y * el.width + x) * 4;
        if (data[i] > 150 && data[i + 1] > 150 && data[i + 2] > 150) {
          if (index === 0) result.inkInRed++; else result.inkInGreen++;
        }
      }
    }
    return result;
  }, textBlue);
}

async function testGraphicsReclaim(browser: Browser, origin: string, terminalId: string, draw: () => void) {
  async function viewer() {
    // browser.newPage creates a separate context with its own inline-image preference.
    const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1080, height: 720 }, hasTouch: true });
    page.setDefaultTimeout(8000);
    const sockets = trackConnections(page);
    await page.addInitScript(() => {
      window.WebSocket = new Proxy(window.WebSocket, {
        construct(target, args: ConstructorParameters<typeof WebSocket>) {
          const socket = new target(...args);
          if (new URL(socket.url).pathname === '/api/graphics') socket.addEventListener('close', event => {
            if (event.code !== 4001) return;
            const { dataset } = document.documentElement;
            dataset.testReplacements = String(Number(dataset.testReplacements ?? 0) + 1);
          });
          return socket;
        },
      });
    });
    await page.goto(`https://owner.${origin}/`);
    await until(async () => sockets.sent.some(frame => frame.type === 'attach' && frame.terminalId === terminalId), 'Viewer did not open the expected pane');
    return { page, sockets, replacements: () => page.locator('html').evaluate(el => Number(el.dataset.testReplacements ?? 0)) };
  }
  type Viewer = Awaited<ReturnType<typeof viewer>>;
  const expectImage = (v: Viewer) => until(async () => (await colors(v.page)).green > 50, 'Viewer did not draw the green PNG');
  const expectReplaced = (v: Viewer, count: number) => until(async () =>
    await v.replacements() === count && await v.page.locator('#inline-images-status').textContent() === graphicsReplaced &&
      (await colors(v.page)).green === 0, `Viewer did not clear its image after replacement ${count}`);
  const pointer = (v: Viewer) => v.page.locator('#terminal canvas').first().tap({ position: { x: 100, y: 100 } });
  const key = (v: Viewer) => v.page.locator('#terminal textarea').press('ArrowLeft');
  const a = await viewer();
  await a.page.locator('#connection-indicator[data-ready="true"]').waitFor();
  draw();
  await expectImage(a);
  const b = await viewer();
  await expectReplaced(a, 1);
  await expectImage(b);
  assert.deepEqual(await Promise.all([a, b].map(v => v.page.evaluate(() => document.hidden))), [false, false]);
  await pause(1000);
  assert.deepEqual(await Promise.all([a.replacements(), b.replacements()]), [1, 0], 'Visible windows reclaimed without a transition or input');
  assert.deepEqual([a.sockets.graphics.opened, b.sockets.graphics.opened], [1, 1], 'Visible windows retried after 4001');

  await show(a.page, true);
  await show(a.page, false);
  await expectImage(a);
  await expectReplaced(b, 1);
  assert.equal(a.sockets.terminal.opened, 1, 'Short hide/reclaim also reopened the terminal');
  await pointer(b);
  await expectImage(b);
  await expectReplaced(a, 2);
  await key(a);
  await expectImage(a);
  await expectReplaced(b, 2);
  await show(b.page, false, true);
  await expectImage(b);
  await expectReplaced(a, 3);

  const opened = a.sockets.graphics.opened;
  const hiddenAt = Date.now();
  await show(a.page, true);
  await a.page.locator('#terminal canvas').first().waitFor({ state: 'detached' });
  assert.ok(Date.now() - hiddenAt >= 4900, 'Replaced viewer released its terminal before the five-second grace period');
  await until(async () => a.sockets.terminal.closed === 1, 'Replaced viewer did not close its terminal socket');
  assert.equal(a.sockets.graphics.opened, opened, 'A hidden, replaced viewer retried its graphics');
  await show(a.page, false);
  await expectImage(a);
  await expectReplaced(b, 3);
  assert.equal(a.sockets.terminal.opened, 2);
  assert.equal(a.sockets.graphics.opened, opened + 1);

  await openSettings(b.page);
  const toggle = b.page.locator('#inline-images-enabled');
  if (!await toggle.isVisible()) await b.page.locator('#inline-images summary').click();
  await toggle.uncheck();
  await closeSettings(b.page);
  const off = b.sockets.graphics.opened;
  await show(b.page, true);
  await show(b.page, false);
  await show(b.page, false, true);
  await pointer(b);
  await key(b);
  await pause(500);
  assert.equal(b.sockets.graphics.opened, off, 'A viewer with images disabled opened a graphics socket');
  assert.equal((await colors(b.page)).green, 0);
  assert.deepEqual(await Promise.all([a.replacements(), b.replacements()]), [3, 3]);
  await expectImage(a);
  console.log('graphics reclaim: two contexts, 4001 without ping-pong, visibility, tap, key, pageshow, five-second detach and opt-out');
}

async function testViewedTabGraphics() {
  for (const acrossWorkspaces of [false, true]) await withGateway(evidence, async ({ origin, herdr }) => {
    const snapshot = () => JSON.parse(herdr('api', 'snapshot')).result.snapshot;
    const { focused_tab_id: first, focused_workspace_id: firstWorkspace } = snapshot();
    const extra = JSON.parse(herdr(acrossWorkspaces ? 'workspace' : 'tab', 'create', '--no-focus')).result;
    const tab = extra.tab.tab_id as string;
    const workspace = acrossWorkspaces ? extra.workspace.workspace_id as string : firstWorkspace;
    const pane = extra.root_pane.pane_id as string;
    const terminalId = extra.root_pane.terminal_id as string;
    assert.ok(first && tab && firstWorkspace && workspace && pane && terminalId);
    const focused = (tabId: string, workspaceId: string) => {
      const state = snapshot();
      return state.focused_tab_id === tabId && state.focused_workspace_id === workspaceId;
    };
    if (acrossWorkspaces) {
      assert.notEqual(firstWorkspace, workspace);
      herdr('tab', 'focus', tab);
      assert.ok(focused(tab, workspace), 'herdr tab.focus did not switch the workspace');
      herdr('tab', 'focus', first);
    }
    assert.ok(focused(first, firstWorkspace));
    const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
      args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
        ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
    try {
      const page = await browser.newPage({ ignoreHTTPSErrors: true });
      // Use the gateway's origin without loading the app or opening a third socket.
      await page.goto(`https://owner.${origin}/api/panes`);
      await page.evaluate(terminalId => {
        const state = { scenes: [] as { visible: boolean; placements: unknown[] }[], roles: [] as string[], observers: 0 };
        Object.assign(window, { focusProbe: state });
        const socket = (path: string) => new WebSocket(new URL(path, location.href.replace(/^http/, 'ws')));
        const graphics = socket('/api/graphics');
        graphics.binaryType = 'arraybuffer';
        graphics.onopen = () => graphics.send(JSON.stringify({ type: 'graphics-attach', terminalId,
          geometry: { cols: 80, rows: 24, cellWidth: 9, cellHeight: 15 } }));
        graphics.onmessage = ({ data }) => {
          if (!(data instanceof ArrayBuffer)) return;
          const length = new DataView(data).getUint32(0, true);
          state.scenes.push(JSON.parse(new TextDecoder().decode(new Uint8Array(data, 4, length))));
          graphics.send(JSON.stringify({ type: 'graphics-ack' }));
        };
        const open = () => {
          const terminal = socket('/api/ws');
          terminal.onopen = () => terminal.send(JSON.stringify({ type: 'attach', hostId: 'local', terminalId, cols: 80, rows: 24 }));
          terminal.onmessage = ({ data }) => {
            const message = JSON.parse(data);
            if (message.type === 'snapshot' && message.role === 'observer') state.observers++;
            if (message.type === 'input-ready') state.roles.push(message.type);
            if ((message.type === 'snapshot' || message.type === 'pty-data') && message.offset > 0)
              terminal.send(JSON.stringify({ type: 'pty-ack', offset: message.offset }));
          };
          return terminal;
        };
        let writer: WebSocket | undefined;
        Object.assign(window, { focusWriter: () => { writer = open(); }, focusObserver: open,
          releaseWriter: () => writer?.close() });
      }, terminalId);
      const status = () => page.evaluate(() => (window as unknown as { focusProbe: {
        scenes: { visible: boolean; placements: unknown[] }[]; roles: string[]; observers: number;
      } }).focusProbe);
      await until(async () => (await status()).scenes.at(-1)?.visible === false, 'Expected an inactive tab on the open graphics socket');
      assert.ok(focused(first, firstWorkspace), 'Graphics alone changed focus');
      await page.evaluate(() => (window as unknown as { focusWriter(): void }).focusWriter());
      await until(async () => (await status()).roles.length === 1 && focused(tab, workspace), 'Terminal attach did not focus the tab');
      herdr('pane', 'run', pane, `printf '\\033[2J\\033[4;2H\\033_Ga=T,t=d,f=100,i=1,c=6,r=2,q=2;${green}\\033\\\\'`);
      await until(async () => (await status()).scenes.some(scene => scene.visible && scene.placements.length > 0),
        'An already-open graphics socket did not show the newly focused tab and image');
      herdr('tab', 'focus', first);
      await until(async () => (await status()).scenes.at(-1)?.visible === false, 'Graphics did not follow the desktop tab change');
      await page.evaluate(() => (window as unknown as { focusObserver(): void }).focusObserver());
      await until(async () => (await status()).observers === 1 && focused(tab, workspace), 'Observer attach did not focus the tab');
      await until(async () => (await status()).scenes.at(-1)?.visible === true, 'Graphics did not follow observer attach');
      herdr('tab', 'focus', first);
      await page.evaluate(() => (window as unknown as { releaseWriter(): void }).releaseWriter());
      await until(async () => (await status()).roles.length === 2 && focused(tab, workspace), 'Input ownership did not focus the tab');
      console.log(`viewed tab (${acrossWorkspaces ? 'two workspaces' : 'same workspace'}): attach, observer attach and writer promotion moved focus; the same graphics socket sent visible:true with an image`);
    } finally { await browser.close(); }
  });
}

export async function testGraphicsCompression() {
  await withGateway(evidence, async ({ origin, root, herdr }) => {
    const pane = JSON.parse(herdr('api', 'snapshot')).result.snapshot.focused_pane_id as string;
    const pixels = Buffer.alloc(64 * 64 * 4);
    for (let i = 0; i < pixels.length; i += 4) { pixels[i] = 255; pixels[i + 3] = 255; }
    const segments = pixels.toString('base64').match(/.{1,4096}/g)!;
    const kitty = segments.map((data, i) => `\x1b_G${i === 0 ? 'a=T,t=d,f=32,s=64,v=64,i=2,c=6,r=3,q=2,' : ''}m=${+(i < segments.length - 1)};${data}\x1b\\`).join('');
    await writeFile(join(root, 'rgba.kitty'), kitty);
    herdr('pane', 'run', pane, `printf '\\033[2J\\033[3;3H'; cat '${join(root, 'rgba.kitty')}'`);
    const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
      args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
        ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
    try {
      let baseline: Awaited<ReturnType<typeof colors>> | undefined;
      let rawBytes = 0;
      for (const mode of ['no-capability', 'no-decoder', 'zlib'] as const) {
        const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1080, height: 720 } });
        try {
          if (mode === 'no-capability') await page.addInitScript(() => {
            const fetch = window.fetch.bind(window);
            window.fetch = async (...args) => {
              const response = await fetch(...args);
              if (new URL(response.url).pathname !== '/api/session' || !response.ok) return response;
              const json = await response.json();
              json.capabilities = json.capabilities.filter((name: string) => name !== 'graphics-zlib');
              return Response.json(json);
            };
          });
          if (mode === 'no-decoder') await page.addInitScript(() => Object.defineProperty(window, 'DecompressionStream', { value: undefined }));
          let attach: { assetCompression?: string } | undefined;
          let image: { bytes: number; encoding?: string } | undefined;
          let acks = 0;
          page.on('websocket', ws => {
            if (new URL(ws.url()).pathname !== '/api/graphics') return;
            ws.on('framesent', ({ payload }) => {
              if (typeof payload !== 'string') return;
              const msg = JSON.parse(payload);
              if (msg.type === 'graphics-attach') attach = msg;
              if (msg.type === 'graphics-ack') acks++;
            });
            ws.on('framereceived', ({ payload }) => {
              if (!Buffer.isBuffer(payload)) return;
              const scene = JSON.parse(payload.toString('utf8', 4, 4 + payload.readUInt32LE()));
              const asset = scene.assets.find((entry: { width: number; height: number; format: number }) =>
                entry.width === 64 && entry.height === 64 && entry.format === 1);
              if (asset) image = { bytes: payload.length, encoding: asset.encoding };
            });
          });
          await page.goto(`https://owner.${origin}/`);
          await until(async () => !!image && acks > 0 && (await colors(page)).red > 100, `RGBA asset was not drawn (${mode})`);
          assert.ok(attach && image);
          const expected = mode === 'zlib' ? 'zlib' : undefined;
          assert.equal(attach.assetCompression, expected);
          assert.equal(image.encoding, expected);
          const visible = await colors(page);
          if (baseline) {
            assert.deepEqual([visible.red, visible.x, visible.y], [baseline.red, baseline.x, baseline.y]);
            if (mode === 'zlib') assert.ok(image.bytes < rawBytes);
            else assert.equal(image.bytes, rawBytes);
          } else { baseline = visible; rawBytes = image.bytes; }
          console.log(`RGBA graphics ${mode}: ${image.bytes} graphics message bytes; ${visible.red} red pixels at ${visible.x},${visible.y}`);
        } finally { await page.close(); }
      }
    } finally { await browser.close(); }
  });
}

// Cover every red/alpha combination as well as arbitrary green and blue values,
// including nonzero color components that Canvas discards at zero alpha.
function pngPixels(alpha: boolean, gamma = false) {
  const u32 = (value: number) => { const bytes = Buffer.alloc(4); bytes.writeUInt32BE(value); return bytes; };
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    return Buffer.concat([u32(data.length), body, u32(crc32(body))]);
  };
  const rows = Buffer.alloc(256 * (1 + 256 * (alpha ? 4 : 3)));
  let pos = 0;
  for (let y = 0; y < 256; y++) {
    pos++; // Filter: none
    for (let x = 0; x < 256; x++) {
      rows[pos++] = x;
      rows[pos++] = x * 37 + y * 71;
      rows[pos++] = (x ^ y) * 53 + 1;
      if (alpha) rows[pos++] = y;
    }
  }
  return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR', Buffer.concat([u32(256), u32(256), Buffer.from([8, alpha ? 6 : 2, 0, 0, 0])])),
    ...(gamma ? [chunk('gAMA', u32(100000))] : []), chunk('IDAT', deflateSync(rows)), chunk('IEND', Buffer.alloc(0)),
  ]).toString('base64');
}

export async function testPngPixels(browser: Browser) {
  const page = await browser.newPage();
  try {
    const source = await readFile(new URL('../src/terminal-graphics.ts', import.meta.url), 'utf8');
    const { outputText } = transpileModule(source, { compilerOptions: { module: ModuleKind.ESNext, target: ScriptTarget.ES2022 } });
    await page.route('https://localhost/**', route => route.fulfill(route.request().url().endsWith('.js')
      ? { contentType: 'text/javascript', body: outputText } : { contentType: 'text/html', body: '<!doctype html>' }));
    await page.goto('https://localhost/');
    const result = await page.evaluate(async inputs => {
      const url = '/graphics.js';
      const { graphicsPixels }: typeof import('../src/terminal-graphics.ts') = await import(url);
      const bitmap = window.createImageBitmap;
      const decoder = window.ImageDecoder;
      let calls = 0;
      window.createImageBitmap = new Proxy(bitmap, {
        apply(target, self, args) { calls++; return Reflect.apply(target, self, args); },
      });
      const results = [];
      for (const input of inputs) {
        const bytes = Uint8Array.from(atob(input), c => c.charCodeAt(0));
        const asset = { id: 'png', byteLength: bytes.length, width: 256, height: 256, format: 2 };
        Object.defineProperty(window, 'ImageDecoder', { configurable: true, value: undefined });
        const reference = await graphicsPixels(asset, bytes);
        Object.defineProperty(window, 'ImageDecoder', { configurable: true, value: decoder });
        calls = 0;
        const actual = await graphicsPixels(asset, bytes);
        if (!reference || !actual || actual.bytes.length !== 256 * 256 * 4) throw new Error('PNG decode failed');
        results.push({ canvasCalls: calls, mismatch: reference.bytes.findIndex((v, i) => v !== actual.bytes[i]) });
      }
      return results;
    }, [pngPixels(false), pngPixels(true), pngPixels(true, true)]);
    assert.deepEqual(result, [{ canvasCalls: 0, mismatch: -1 }, { canvasCalls: 0, mismatch: -1 }, { canvasCalls: 1, mismatch: -1 }]);
  } finally { await page.close(); }
}

export async function testGatewayGraphics() {
  await testGraphicsCompression();
  await testViewedTabGraphics();
  await withGateway(evidence, async ({ origin, root, herdr, rpc, stopGateway, startGateway }) => {
    const first = JSON.parse(herdr('api', 'snapshot')).result.snapshot.focused_pane_id as string;
    herdr('pane', 'split', '--pane', first, '--direction', 'right');
    const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
      args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
        ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
    try {
      await testPngPixels(browser);
      const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1080, height: 720 }, hasTouch: true });
      page.setDefaultTimeout(8000);
      const errors: string[] = [];
      page.on('pageerror', error => errors.push(error.message));
      let graphicsSockets = 0, terminalSockets = 0;
      page.on('websocket', ws => {
        const path = new URL(ws.url()).pathname;
        if (path === '/api/graphics') graphicsSockets++;
        if (path === '/api/ws') terminalSockets++;
      });
      // Start with a saved opt-out so the layout probe has a stable baseline.
      await page.addInitScript(key => localStorage.setItem(key, 'false'), graphicsPreference);
      await page.addInitScript(() => {
        let latest: WebSocket | undefined;
        let terminal: WebSocket | undefined;
        let lastPlacement: { id: string; z: number } | undefined;
        Object.defineProperty(window, 'closeGraphicsForTest', { value: () => latest?.close() });
        Object.defineProperty(window, 'closeTerminalForTest', { value: () => terminal?.close(4000) });
        Object.defineProperty(window, 'graphicsSceneForTest', { value: (phase: 'vacant' | 'more' | 'last') => {
          const id = lastPlacement?.id;
          if (!id) throw new Error('No live placement to forget');
          const vacant = phase === 'vacant';
          const json = new TextEncoder().encode(JSON.stringify({ visible: true, cols: 1000, rows: 600, cellWidth: 10, cellHeight: 17,
            assets: [], retained: [], omitted: vacant ? [] : [id], more: phase === 'more',
            placements: vacant ? [] : [{ id, col: 0, row: 0, cols: 1, rows: 1,
              sourceX: 0, sourceY: 0, sourceWidth: 1, sourceHeight: 1, offsetX: 0, offsetY: 0, z: 0 }] }));
          const data = new ArrayBuffer(4 + json.length);
          new DataView(data).setUint32(0, json.length, true);
          new Uint8Array(data, 4).set(json);
          // The client ACKs asynchronously, after it has applied the packet. The socket wrapper below
          // pairs each ACK with its packet in order and drops the ones that answer synthetic frames.
          latest!.dispatchEvent(new MessageEvent('message', { data }));
        } });
        window.WebSocket = new Proxy(window.WebSocket, {
          construct(target, args: ConstructorParameters<typeof WebSocket>) {
            const socket = new target(...args);
            const path = new URL(socket.url).pathname;
            if (path === '/api/ws') terminal = socket;
            if (path === '/api/graphics') {
              latest = socket;
              // The client consumes packets and sends one ACK per packet, strictly in arrival order.
              const synthetic: boolean[] = [];
              const send = socket.send.bind(socket);
              socket.send = (data: Parameters<WebSocket['send']>[0]) => {
                if (data === '{"type":"graphics-ack"}' && synthetic.shift()) return;
                send(data);
              };
              socket.addEventListener('message', event => {
                if (event.data instanceof ArrayBuffer) synthetic.push(!event.isTrusted);
                if (!event.isTrusted || !(event.data instanceof ArrayBuffer)) return;
                const size = new DataView(event.data).getUint32(0, true);
                const scene = JSON.parse(new TextDecoder().decode(new Uint8Array(event.data, 4, size)));
                lastPlacement = scene.placements.find((p: { z: number }) => p.z >= 0) ?? lastPlacement;
              });
            }
            return socket;
          },
        });
      });
      const pending = page.waitForResponse('**/api/catalog');
      await page.goto(`https://owner.${origin}/`);
      const panes = (await (await pending).json()).panes as PaneInfo[];
      assert.equal(panes.length, 2);
      const [target, sibling] = panes;
      const probe = join(root, 'pty-probe.py');
      await writeFile(probe, `import fcntl, json, os, signal, struct, sys, termios, time
count = 0
def resized(*args):
    global count
    count += 1
signal.signal(signal.SIGWINCH, resized)
path = sys.argv[1]
while not os.path.exists(path + '.stop'):
    rows, cols, xpixel, ypixel = struct.unpack('HHHH', fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))
    with open(path + '.tmp', 'w') as f:
        json.dump(dict(rows=rows, cols=cols, xpixel=xpixel, ypixel=ypixel, signals=count), f)
    os.replace(path + '.tmp', path)
    time.sleep(.05)
`);
      const samples = [['target', target.paneId], ['sibling', sibling.paneId]] as const;
      const extra = JSON.parse(herdr('tab', 'create', '--no-focus')).result;
      const extraTab = extra.tab.tab_id;
      const extraPane = extra.root_pane.pane_id;
      assert.ok(extraTab && extraPane, JSON.stringify(extra));
      const probes = [...samples, ['otherTab', extraPane] as const];
      for (const [name, id] of probes) herdr('pane', 'run', id, `python3 '${probe}' '${join(root, name)}'`);
      type Winsize = { rows: number; cols: number; xpixel: number; ypixel: number; signals: number };
      const measure = async (phase: string) => {
        const layout = JSON.parse(herdr('pane', 'layout', '--pane', target.paneId)).result.layout;
        const results = {} as Record<typeof probes[number][0], Winsize>;
        for (const [name] of probes) {
          const path = join(root, name);
          await until(async () => {
            const value = await readFile(path, 'utf8').then(text => JSON.parse(text) as Winsize, () => undefined);
            if (!value) return false;
            results[name] = value;
            return true;
          }, `PTY size missing for ${name}`);
        }
        const value = { area: layout.area, ...results };
        console.log(`images ${phase}:`, JSON.stringify(value));
        return value;
      };
      const ready = page.locator('#connection-indicator[data-ready="true"]');
      await ready.waitFor();
      const settings = page.locator('#inline-images');
      const checkbox = page.getByRole('checkbox', { name: '인라인 이미지 표시' });
      const openImageSettings = async () => {
        await openSettings(page);
        if (!await checkbox.isVisible()) await settings.locator('summary').click();
      };
      const changeImages = async (enabled: boolean) => {
        await openImageSettings();
        await checkbox.setChecked(enabled);
        await closeSettings(page);
      };
      await openImageSettings();
      assert.equal(await checkbox.isChecked(), false);
      await closeSettings(page);
      assert.equal(graphicsSockets, 0);
      const before = await measure('before');
      await changeImages(true);
      await until(async () => (await page.locator('#inline-images-status').textContent()) === '',
        'Initial graphics scene missing');
      await pause(150);
      const during = await measure('during');
      await changeImages(false);
      await until(async () => {
        const area = JSON.parse(herdr('pane', 'layout', '--pane', target.paneId)).result.layout.area;
        return area.width === before.area.width && area.height === before.area.height;
      }, 'Shared layout did not restore');
      await pause(150);
      const after = await measure('after');
      assert.deepEqual(before.target, during.target, 'Direct attach winsize changed');
      assert.deepEqual(before.target, after.target, 'Direct attach winsize did not restore');
      assert.ok(during.sibling.signals > before.sibling.signals);
      assert.ok(during.otherTab.signals > before.otherTab.signals);
      assert.ok(during.sibling.xpixel > 0 && during.otherTab.ypixel > 0);
      assert.equal(await page.evaluate(() => localStorage.getItem('beardr.inline-images.v1')), 'false');
      await changeImages(true);
      const readyForHeight = async (height: number) => {
        const oldGrid = await page.locator('#dimensions').textContent();
        await page.setViewportSize({ width: 390, height });
        const layout = () => JSON.parse(herdr('pane', 'layout', '--pane', target.paneId)).result.layout.area;
        let grid: string | null, area: { height: number };
        await until(async () => {
          grid = await page.locator('#dimensions').textContent();
          const rows = Number(grid?.split('×')[1]);
          area = layout();
          // Fit scales the shared 40-row surface from the pane's 38-row inner grid.
          // The smaller D2Coding cells make that initial fit leave up to six extra rows.
          return grid !== oldGrid && rows > 40 && area.height >= rows && area.height <= rows + 6;
        }, `Graphics surface did not settle for ${height}px`).catch(async error => {
          throw new Error(`${error.message} (grid ${grid}, area ${JSON.stringify(area)}, status: ${await page.locator('#inline-images-status').textContent()})`, { cause: error });
        });
        await pause(200);
      };
      await readyForHeight(1400);
      const keyboardStart = await measure('keyboard start');
      const keyboardSteps: (typeof keyboardStart)[] = [];
      for (const height of [1100, 1400, 1100, 1400]) {
        await readyForHeight(height);
        keyboardSteps.push(await measure(`keyboard ${height}px`));
      }
      const keyboardEnd = keyboardSteps.at(-1)!;
      const socketsBeforeRetry = graphicsSockets;
      const terminalsBeforeRetry = terminalSockets;
      await page.evaluate(() => (window as unknown as { closeGraphicsForTest(): void }).closeGraphicsForTest());
      await until(async () => graphicsSockets === socketsBeforeRetry + 1 && (await page.locator('#inline-images-status').textContent()) === '',
        'Graphics did not reconnect to the expanded surface');
      await pause(200);
      assert.equal(terminalSockets, terminalsBeforeRetry, 'Graphics-only retry reattached the terminal');
      const afterRetry = await measure('keyboard reconnect');
      for (const [previous, current] of [keyboardStart, ...keyboardSteps].slice(0, -1).map((step, index) => [step, keyboardSteps[index]])) {
        assert.equal(current.otherTab.signals - previous.otherTab.signals, 1, 'Keyboard resize should change the other tab only once');
        assert.equal(current.sibling.signals - previous.sibling.signals, 1, 'Keyboard resize should change the sibling only once');
      }
      assert.deepEqual(afterRetry.otherTab, keyboardEnd.otherTab, 'Retry reset the other tab PTY');
      assert.deepEqual(afterRetry.sibling, keyboardEnd.sibling, 'Retry reset the sibling PTY');
      await page.setViewportSize({ width: 1080, height: 720 });
      await changeImages(false);
      for (const [name] of probes) await writeFile(join(root, `${name}.stop`), '');
      await pause(150);
      await changeImages(true);
      const kitty = (id: number, z: number, data: string) => `\\033_Ga=T,t=d,f=100,i=${id},c=6,r=2,z=${z},q=2;${data}\\033\\\\`;
      herdr('pane', 'run', target.paneId, `seq 80; printf '\\033[2J\\033[4;2H${kitty(1, -1, red)}\\033[4;12H${kitty(2, 0, green)}\\033[4;2HMMMMMM\\033[4;12HMMMMMM\\033[8;1H'`);
      await until(async () => {
        const { red, green, inkInRed, inkInGreen } = await colors(page);
        return red > 50 && green > 50 && inkInRed > 5 && inkInGreen === 0;
      }, 'Kitty PNGs did not render under and above the text');
      const initial = await colors(page);
      await page.screenshot({ path: `${evidence}inline-images.png` });
      await changeImages(false);
      await until(async () => { const c = await colors(page); return c.red === 0 && c.green === 0; }, 'Image survived opt-out');
      assert.equal(await page.evaluate(() => localStorage.getItem('beardr.inline-images.v1')), 'false');
      await changeImages(true);
      await until(async () => (await colors(page)).y === initial.y, 'Image did not return after re-enabling graphics');
      const startSocket = async () => await page.evaluate(async terminalId => {
        const second = new WebSocket(new URL('/api/graphics', location.href.replace(/^http/, 'ws')));
        const result = await new Promise<number>((resolve, reject) => {
          second.onopen = () => second.send(JSON.stringify({ type: 'graphics-attach', terminalId,
            geometry: { cols: 20, rows: 15, cellWidth: 10, cellHeight: 17 } }));
          second.onerror = () => reject(new Error('Could not open replacement graphics socket'));
          second.onmessage = ({ data }) => { if (typeof data !== 'string') resolve(1); };
        });
        // Leave the replacement unacknowledged for the server's timeout.
        await new Promise<void>((resolve, reject) => {
          second.onclose = () => resolve();
          setTimeout(() => reject(new Error('Unacknowledged graphics socket stayed open')), 6500);
        });
        return result;
      }, target.terminalId);
      const replacement = startSocket();
      await until(async () => (await page.locator('#inline-images-status').textContent())?.includes('다른 창이나 기기에서') ?? false,
        'Previous viewer did not yield the slot');
      assert.equal(await replacement, 1);
      const socketsAfterReplacement = graphicsSockets;
      const terminalsAfterReplacement = terminalSockets;
      await page.evaluate(() => (window as unknown as { closeTerminalForTest(): void }).closeTerminalForTest());
      await until(() => Promise.resolve(terminalSockets > terminalsAfterReplacement), 'Terminal did not retry after its socket was closed');
      await ready.waitFor();
      await pause(400);
      assert.equal(graphicsSockets, socketsAfterReplacement, 'Superseded viewer tried to reclaim the slot after terminal reconnect');
      await changeImages(false);
      await changeImages(true);
      await until(async () => (await colors(page)).green > 50, 'Viewer could not reclaim the graphics slot');
      const terminalsBeforeStop = terminalSockets;
      const graphicsBeforeStop = graphicsSockets;
      await stopGateway();
      await ready.waitFor({ state: 'detached' });
      assert.equal(graphicsSockets, graphicsBeforeStop, 'Graphics retried before the terminal reconnected');
      await startGateway();
      await ready.waitFor();
      await until(async () => graphicsSockets === graphicsBeforeStop + 1 && (await colors(page)).green > 50,
        'Graphics did not return after terminal auto-reconnect');
      assert.ok(terminalSockets > terminalsBeforeStop);
      const socketsBeforeRecovery = graphicsSockets;
      type ScenePhase = 'vacant' | 'more' | 'last';
      const syntheticScene = (phase: ScenePhase) => page.evaluate(phase =>
        (window as unknown as { graphicsSceneForTest(phase: ScenePhase): void }).graphicsSceneForTest(phase), phase);
      await syntheticScene('vacant');
      await syntheticScene('more');
      await until(async () => (await colors(page)).green === 0, 'The test image did not leave the cache');
      await pause(350);
      assert.equal(graphicsSockets, socketsBeforeRecovery, 'A partial scene caused premature recovery');
      await syntheticScene('last');
      await until(async () => graphicsSockets === socketsBeforeRecovery + 1 && (await colors(page)).green > 50,
        'A forgotten visible asset did not recover on a new graphics connection');
      await rpc('pane.scroll', { pane_id: target.paneId, offset_from_bottom: 3 });
      await until(async () => {
        const next = await colors(page);
        return next.y > initial.y && next.inkInRed > 5 && next.inkInGreen === 0;
      }, 'Scrolled images did not move with the text');
      await page.screenshot({ path: `${evidence}inline-images-scrolled.png` });
      await rpc('pane.scroll', { pane_id: target.paneId, offset_from_bottom: 0 });
      await until(async () => (await colors(page)).y === initial.y, 'Image did not return after scrolling');
      await openSettings(page);
      await page.getByRole('button', { name: '터미널 글꼴 키우기' }).click();
      await closeSettings(page);
      await until(async () => { const next = await colors(page); return next.y > initial.y && next.green > initial.green; },
        'Images did not follow the resized terminal cells');
      await page.setViewportSize({ width: 980, height: 680 });
      await until(async () => (await colors(page)).green > 50, 'Image missing after viewport resize');
      const beforePinch = await colors(page);
      const canvas = page.locator('#terminal canvas').first();
      await canvas.evaluate(el => {
        const fire = (type: string, xs: number[]) => el.dispatchEvent(new TouchEvent(type, {
          touches: xs.map((clientX, identifier) => new Touch({ identifier, target: el, clientX, clientY: 160 })),
          bubbles: true, cancelable: true,
        }));
        fire('touchstart', [100, 200]);
        fire('touchmove', [80, 220]);
      });
      assert.equal(await canvas.evaluate(el => el.style.transform), 'scale(1.375)');
      await canvas.evaluate(el => el.dispatchEvent(new TouchEvent('touchend', { touches: [], bubbles: true, cancelable: true })));
      await until(async () => (await colors(page)).green > beforePinch.green, 'Image did not follow pinch resize');
      const choose = async (index: number) => {
        const choices = page.locator('.pane-choice');
        await page.locator('#pane-menu:visible, .pane-choice:visible').first().waitFor();
        if (!await choices.first().isVisible()) await page.locator('#pane-menu').click();
        await choices.nth(index).click();
      };
      await choose(1);
      await until(async () => { const c = await colors(page); return c.red === 0 && c.green === 0; }, 'Image survived pane switch');
      await choose(0);
      await until(async () => (await colors(page)).green > 50, 'Image did not return on pane switch');
      // Leave room for the pane chips and the larger cells kept from the pinch test.
      await page.setViewportSize({ width: 390, height: 1600 });
      const dimension = page.locator('#dimensions');
      const gridRows = async () => Number((await dimension.textContent())?.split('×')[1]);
      await until(async () => await gridRows() > 45, 'Expected a tall attach PTY');
      await until(async () => {
        const layout = JSON.parse(herdr('pane', 'layout', '--pane', target.paneId)).result.layout;
        return layout.area.height > 45 && (await page.locator('#inline-images-status').textContent()) === '';
      }, 'Graphics did not fit the tall attach');
      const portraitRows = join(root, 'portrait-rows');
      await until(async () => {
        herdr('pane', 'run', target.paneId, `stty size > '${portraitRows}'`);
        return Number((await readFile(portraitRows, 'utf8').catch(() => '')).split(' ')[0]) > 45;
      }, 'Herdr did not resize the tall attach PTY');
      const cellHeight = await canvas.evaluate((el: HTMLCanvasElement) => el.height) / await gridRows();
      herdr('pane', 'run', target.paneId, `printf '\\033[43;2H${kitty(3, 0, green)}\\033[1;1H'`);
      await until(async () => (await colors(page)).greenBottom > 42 * cellHeight, 'Kitty image below the initial pane boundary was not drawn');
      await page.screenshot({ path: `${evidence}inline-images-portrait.png` });
      await page.setViewportSize({ width: 980, height: 680 });
      await until(async () => (await colors(page)).green > 50, 'Image missing after returning to landscape');
      await changeImages(false);
      await until(async () => { const c = await colors(page); return c.red === 0 && c.green === 0; }, 'Image survived opt-out');
      assert.equal(await page.evaluate(() => localStorage.getItem('beardr.inline-images.v1')), 'false');
      await noPong(origin, target.terminalId);
      assert.deepEqual(errors, []);
      console.log('images: toggle, PNG layering, scroll, font/viewport resize, pinch, pane switch, opt-out', JSON.stringify({ before, during, after }));
      await page.close();
      await testGraphicsReclaim(browser, origin, target.terminalId, () => {
        herdr('pane', 'run', target.paneId, `printf '\\033[2J\\033[4;2H${kitty(4, 0, green)}\\033[8;1H'`);
      });
    } finally { await browser.close(); }
  });
}

async function loopbackPort() {
  const listener = createServer().listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const address = listener.address();
  assert.ok(address && typeof address !== 'string');
  await new Promise<void>((resolve, reject) => listener.close(error => error ? reject(error) : resolve()));
  return address.port;
}

async function testRemoteGraphics(visibilityOnly = false) {
  const id = 'a'.repeat(32), host = `ssh:${id}`, label = 'Isolated SSH PC', session = 'remote';
  const proof = join(evidence, 'remote');
  let remote: (...args: string[]) => string;
  let graphicsSocket: string, policy: string, remoteCwd: string;
  const socketExists = (path: string) => stat(path).then(info => info.isSocket(), () => false);
  await withGateway(proof, async ({ origin, root, herdr }) => {
    const visibilityProbe = async () => {
      const id = JSON.parse(remote('api', 'snapshot')).result.snapshot.focused_pane_id as string;
      const probe = await paneSizeProbe(join(root, 'remote-size'), command => remote('pane', 'run', id, command));
      return { id, probe };
    };
    const remoteSize = visibilityOnly ? await visibilityProbe() : undefined;
    const generation = async () => {
      const state = join(root, 'gateway');
      for (const entry of await readdir(state)) {
        const dir = join(state, entry);
        if (entry.startsWith('s') && await socketExists(join(dir, 'c'))) return dir;
      }
      throw new Error('Missing test SSH master control socket');
    };
    const mux = (dir: string, operation: 'cancel' | 'forward' | 'exit') => execFileSync(join(root, 'ssh'),
      ['-S', join(dir, 'c'), '-O', operation, ...(operation !== 'exit' ? ['-L', `${join(dir, 'g')}:${graphicsSocket}`] : []),
        '-oProxyCommand=false', '--', 'beardr.invalid'], { timeout: 3000, encoding: 'utf8' });
    const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
      args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
        ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
    try {
      const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1200, height: 800 } });
      page.setDefaultTimeout(8000);
      const sockets = remoteSize && trackConnections(page);
      const base = `https://owner.${origin}`;
      const ready = page.locator('#connection-indicator[data-ready="true"]');
      const graphicsStatus = page.locator('#inline-images-status');
      const choice = (label: string) => page.locator('.host').filter({ has: page.locator('.host-name').getByText(label, { exact: true }) }).locator('.pane-choice');
      const choose = async (label: string) => {
        if (await page.locator('#pane-menu').isVisible()) await page.locator('#pane-menu').click();
        await choice(label).click({ timeout: 12_000 });
        await ready.waitFor();
      };
      const checkbox = page.locator('#inline-images-enabled');
      const changeImages = async (enabled: boolean) => {
        await openSettings(page);
        if (!await checkbox.isVisible()) await page.locator('#inline-images summary').click();
        await checkbox.setChecked(enabled);
        await closeSettings(page);
      };
      const assertRemoteLine = async (text: string) => {
        const recorded = join(remoteCwd, 'input-line');
        const input = page.locator('#terminal textarea');
        await rm(recorded, { force: true });
        await input.press('Control+G');
        await until(async () => await readFile(recorded, 'utf8').catch(() => undefined) === text,
          'Remote shell did not record the expected unsubmitted input line');
        await input.press('Control+U');
      };
      const assertRemoteInput = async (text: string) => {
        await page.locator('#terminal textarea').focus();
        await page.keyboard.insertText(text);
        await assertRemoteLine(text);
      };
      let graphicsClosed = 0, graphicsOpened = 0, imageToken = '';
      page.on('websocket', ws => {
        if (new URL(ws.url()).pathname === '/api/graphics') {
          graphicsOpened++;
          ws.on('close', () => graphicsClosed++);
        } else if (new URL(ws.url()).pathname === '/api/ws') {
          ws.on('framereceived', ({ payload }) => {
            // Terminal output may be binary; `input-ready` is always JSON text.
            if (typeof payload !== 'string') return;
            const frame = JSON.parse(payload);
            if (frame.type === 'input-ready') imageToken = frame.imageToken;
          });
        }
      });
      await page.goto(base);
      await ready.waitFor();
      let localPane: PaneInfo | undefined, remotePane: PaneInfo | undefined;
      await until(async () => {
        const panes = await page.evaluate(async () => (await fetch('/api/panes')).json() as Promise<PaneInfo[]>);
        localPane = panes.find(pane => pane.host.id === 'local');
        remotePane = panes.find(pane => pane.host.id === host);
        return !!localPane && !!remotePane;
      }, 'The remote machine did not appear');
      assert.ok(localPane && remotePane);
      if (remoteSize && sockets) {
        await page.setViewportSize({ width: 390, height: 844 });
        await choose(label);
        assert.equal(remotePane.paneId, remoteSize.id);
        await visibilityLifecycle(page, remotePane, remoteSize.probe, sockets);
        return;
      }
      assert.equal(await page.evaluate(key => localStorage.getItem(key), graphicsPreference), null);
      const image = (data: string) => `printf '\\033[2J\\033[4;2H\\033_Ga=T,t=d,f=100,i=1,c=6,r=2,q=2;${data}\\033\\\\\\033[8;1H'`;
      herdr('pane', 'run', localPane.paneId, image(red));
      await until(async () => { const c = await colors(page); return c.red > 50 && c.green === 0; }, 'Local red PNG did not render');
      await choose(label);
      remote('pane', 'run', remotePane.paneId, image(green));
      await until(async () => { const c = await colors(page); return c.green > 50 && c.red === 0; }, 'Remote green PNG did not replace the local PNG');
      await page.screenshot({ path: join(proof, 'remote-green.png') });
      const rejected = (hostId: string, terminalId: string) => page.evaluate(({ hostId, terminalId }) =>
        new Promise<string>((resolve, reject) => {
          const socket = new WebSocket(new URL('/api/graphics', location.href.replace(/^http/, 'ws')));
          const timer = setTimeout(() => { socket.close(); reject(new Error('Graphics attach rejection timed out')); }, 3000);
          let message = '';
          socket.onopen = () => socket.send(JSON.stringify({ type: 'graphics-attach', hostId, terminalId,
            geometry: { cols: 80, rows: 24, cellWidth: 9, cellHeight: 15 } }));
          socket.onmessage = event => { message = typeof event.data === 'string' ? event.data : 'unexpected image'; };
          socket.onclose = () => { clearTimeout(timer); resolve(message); };
        }), { hostId, terminalId });
      for (const [hostId, terminalId] of [[host, localPane.terminalId], [`ssh:${'b'.repeat(32)}`, remotePane.terminalId]]) {
        assert.deepEqual(JSON.parse(await rejected(hostId, terminalId)), { type: 'graphics-unavailable' });
        assert.ok((await colors(page)).green > 50, 'A rejected request displaced the remote viewer');
      }
      await choose('Isolated test PC');
      await until(async () => { const c = await colors(page); return c.red > 50 && c.green === 0; }, 'Remote PNG leaked into the local pane');
      await until(async () => graphicsClosed >= 4, 'Old graphics viewers did not close on host switch');

      // Stop only the graphics forward, not the remote server's client socket:
      // the native herdr terminal attach command also needs that socket.
      const dir = await generation();
      mux(dir, 'cancel');
      await rm(join(dir, 'g'), { force: true });
      try {
        await choose(label);
        await until(async () => !!(await graphicsStatus.textContent()), 'No graphics failure was shown');
        await assertRemoteInput('TEXT_WITHOUT_GRAPHICS');
        const c = await colors(page);
        assert.equal(c.red + c.green, 0, 'An image persisted with the graphics socket missing');
      } finally { mux(dir, 'forward'); }
      await changeImages(false);
      await changeImages(true);
      await until(async () => (await colors(page)).green > 50, 'Remote image did not return after the socket recovered');

      await changeImages(false);
      const offSockets = graphicsOpened;
      await page.reload();
      await ready.waitFor();
      await choose(label);
      assert.equal(await checkbox.isChecked(), false);
      assert.equal(await page.evaluate(key => localStorage.getItem(key), graphicsPreference), 'false');
      assert.equal((await colors(page)).blue, 0, 'The text marker must not be present before remote output');
      remote('pane', 'run', remotePane.paneId, `printf '\\033[38;2;${textBlue.join(';')}mTEXT_WITH_GRAPHICS_OFF\\033[0m\\n'`);
      await until(async () => (await colors(page)).blue > 20, 'Remote terminal text did not render with graphics off');
      await assertRemoteInput('INPUT_WITH_GRAPHICS_OFF');
      const off = await colors(page);
      assert.equal(off.red + off.green, 0, 'An inline image rendered with the saved setting off');
      assert.equal(graphicsOpened, offSockets, 'Saved opt-out opened a graphics socket after reload');
      await page.screenshot({ path: join(proof, 'remote-saved-off.png') });
      // Uploads use the terminal connection and remain available with graphics off.
      const bytes = Buffer.from(green, 'base64');
      const imageDir = join(remoteCwd, '.beardr');
      const attached = page.locator('#attach-image');
      const terminal = remotePane.terminalId;
      const uploadResponse = () => page.waitForResponse(response => new URL(response.url()).pathname === '/api/pane/image');
      const pasteImage = () => page.locator('#terminal textarea').evaluate((input, bytes) => {
        const clipboard = new DataTransfer();
        clipboard.items.add(new File([new Uint8Array(bytes)], 'clipboard.png', { type: 'image/png' }));
        clipboard.setData('text/plain', 'IMAGE_TEXT_MUST_NOT_BE_PASTED');
        input.dispatchEvent(new ClipboardEvent('paste', { clipboardData: clipboard, bubbles: true, cancelable: true }));
      }, [...bytes]);
      const verifyStored = async (select: () => Promise<void>) => {
        const [response] = await Promise.all([uploadResponse(), select()]);
        const result = await response.json();
        assert.equal(response.status(), 200, JSON.stringify(result));
        assert.equal(result.usedFallback, false);
        assert.equal(dirname(result.path), imageDir);
        assert.match(result.path, /\/paste-\d{8}-\d{6}-[a-f0-9]{12}\.png$/);
        assert.deepEqual(await readFile(result.path), bytes);
        assert.equal((await stat(result.path)).mode & 0o777, 0o600);
        await assertRemoteLine(`@"${result.path}" `);
      };
      await verifyStored(async () => {
        const [chooser] = await Promise.all([page.waitForEvent('filechooser'), attached.click()]);
        await chooser.setFiles({ name: 'chosen.png', mimeType: 'image/png', buffer: bytes });
      });
      await verifyStored(pasteImage);
      assert.equal((await stat(imageDir)).mode & 0o777, 0o700);
      assert.equal(await readFile(join(imageDir, '.gitignore'), 'utf8'), '*\n');
      const apiUpload = (target: string, token: string, size: number, png = true) => page.evaluate(async ({ target, terminal, token, size, signature }) => {
        const body = new Uint8Array(size);
        if (size >= signature.length) body.set(signature);
        const query = new URLSearchParams({ hostId: target, terminalId: terminal });
        const response = await fetch(`/api/pane/image?${query}`, { method: 'POST', body, signal: AbortSignal.timeout(12_000),
          headers: { 'Content-Type': 'application/octet-stream', 'X-Beardr-Image-Token': token } });
        return [response.status, (await response.json()).error];
      }, { target, terminal, token, size, signature: png ? [...bytes] : [] });
      assert.match(imageToken, /^[a-f0-9]{32}$/);
      // Test early rejection without racing a browser's 32 MiB upload against
      // a response that does not require the body to arrive.
      const oversized = await new Promise<unknown>((resolve, reject) => {
        const query = new URLSearchParams({ hostId: host, terminalId: terminal });
        const fixture = new URL(base);
        const upload = httpsRequest({ hostname: '127.0.0.1', port: Number(fixture.port), servername: fixture.hostname,
          path: `/api/pane/image?${query}`, method: 'POST', rejectUnauthorized: false, agent: false,
          signal: AbortSignal.timeout(8_000), headers: { Host: fixture.host, Origin: base, Connection: 'close',
            'Content-Type': 'application/octet-stream', 'Content-Length': 32 * 1024 * 1024 + 1, 'X-Beardr-Image-Token': imageToken } }, async response => {
          try {
            let body = '';
            for await (const chunk of response) body += chunk;
            resolve([response.statusCode, JSON.parse(body).error]);
          } catch (error) { reject(error); }
        });
        upload.on('error', reject);
        upload.end();
      });
      assert.deepEqual(oversized, [413, { code: 'image_too_large' }]);
      assert.deepEqual(await apiUpload(host, imageToken, bytes.length, false), [415, { code: 'invalid_image_format' }]);
      await assertRemoteLine('');
      await rm(imageDir, { recursive: true });
      const rejectedCopy = async () => {
        const [response] = await Promise.all([uploadResponse(), pasteImage()]);
        assert.equal(response.status(), 502);
        assert.deepEqual(await response.json(), { error: { code: 'remote_image_storage_failed' } });
        await page.getByText('원격 pane의 작업 폴더에 이미지를 저장하지 못했습니다.', { exact: false }).waitFor();
        await assertRemoteLine('');
      };
      const untouched = join(root, 'untouched');
      await mkdir(untouched);
      await symlink(untouched, imageDir);
      await rejectedCopy();
      assert.deepEqual(await readdir(untouched), []);
      await rm(imageDir);
      await mkdir(imageDir, { mode: 0o700 });
      await chmod(imageDir, 0o755);
      await rejectedCopy();
      assert.deepEqual(await readdir(imageDir), []);
      await rm(imageDir, { recursive: true });
      console.log('remote attachment: picker and clipboard bytes, quoted input, size and format limits, symlink and mode rejection');

      await changeImages(true);
      await until(async () => (await colors(page)).green > 50, 'Remote image did not return after enabling graphics');

      const beforeDrop = graphicsClosed;
      const expiredToken = imageToken;
      // Hold the remote process in its fixture wrapper until the SSH master is lost.
      const hold = join(root, 'hold-image-upload');
      const started = join(root, 'image-upload-started');
      await writeFile(hold, '');
      const pendingUpload = apiUpload(host, expiredToken, bytes.length);
      try {
        await until(() => stat(started).then(() => true, () => false), 'Remote writer did not reach the fixture barrier');
        mux(dir, 'exit');
        assert.deepEqual(await pendingUpload, [502, { code: 'machine_unavailable' }]);
      } finally { await rm(hold, { force: true }); }
      await ready.waitFor({ state: 'detached' });
      await until(async () => graphicsClosed > beforeDrop && (await colors(page)).green === 0,
        'Viewer or image stayed present after SSH disconnected');
      await choose(label); // Machine loss keeps the existing explicit reconnect behavior.
      await until(async () => (await colors(page)).green > 50, 'Remote image did not return after SSH reconnected');
      assert.deepEqual(await apiUpload(host, expiredToken, bytes.length), [409, { code: 'input_not_ready' }]);
      assert.equal(await stat(imageDir).then(() => true, () => false), false);
      await assertRemoteLine('');

      const before = graphicsClosed;
      await writeFile(policy, '', { mode: 0o600 });
      await ready.waitFor({ state: 'detached', timeout: 12_000 });
      await until(async () => graphicsClosed > before && (await colors(page)).green === 0,
        'Remote viewer or image survived machine revocation');
      assert.deepEqual(await apiUpload(host, imageToken, bytes.length), [404, { code: 'unknown_host' }]);
      await choose('Isolated test PC');
      await until(async () => { const c = await colors(page); return c.red > 50 && c.green === 0; }, 'Local image did not survive remote revocation');
      await page.screenshot({ path: join(proof, 'local-after-revocation.png') });

      await changeImages(false);
      await page.addInitScript(() => Object.defineProperty(window, 'localStorage', {
        get() { throw new DOMException('Storage blocked for this page', 'SecurityError'); },
      }));
      await page.reload();
      await ready.waitFor();
      await until(async () => (await colors(page)).red > 50, 'The default did not enable graphics with storage blocked');
      await changeImages(false);
      await until(async () => (await colors(page)).red === 0, 'Could not disable graphics for the page with storage blocked');
      assert.equal(await checkbox.isChecked(), false);
      console.log('remote images: default-on local/SSH PNGs, saved off with text/input after reload, blocked storage, host switches, graphics-only failure, SSH reconnect, allowlist revocation');
    } finally { await browser.close(); }
  }, async ({ root, env, start }) => {
    assert.notEqual(process.getuid?.(), 0, 'Run the loopback SSH fixture without root');
    const exe = (name: string) => execFileSync('/bin/sh', ['-c', `command -v ${name}`], { encoding: 'utf8' }).trim();
    const sshd = exe('sshd'), ssh = exe('ssh');
    const folder = join(root, 'config/herdr/sessions', session);
    graphicsSocket = join(folder, 'herdr-client.sock');
    remoteCwd = join(root, '원격 work');
    const python = exe('python3');
    await writeFile(join(root, 'python3'), `#!/bin/sh
if [ "$1" = -I ] && [ -f '${root}/hold-image-upload' ]; then
    touch '${root}/image-upload-started'
    exec sleep 5
fi
exec '${python}' "$@"
`, { mode: 0o700 });
    remote = (...args) => execFileSync('herdr', ['--session', session, ...args], { env, timeout: 3000, encoding: 'utf8' });
    await mkdir(remoteCwd);
    start('herdr-remote', 'herdr', ['--session', session, 'server']);
    await until(() => socketExists(join(folder, 'herdr.sock')), 'Remote named session did not start');
    remote('workspace', 'create', '--cwd', remoteCwd, '--label', 'Remote images');
    await until(() => socketExists(graphicsSocket), 'Remote named session has no client socket');
    if (visibilityOnly) await startShellClient(root, session, start);

    // OpenSSH denies Unix-socket forwarding from an unprivileged daemon. Map
    // this user to root inside a private Linux user/mount namespace only.
    const username = 'root';
    const privsep = join(root, 'sshd-empty'), shadow = join(root, 'shadow');
    await mkdir(privsep, { mode: 0o755 });
    // The namespace's test account is key-only; don't consult the host shadow file.
    await writeFile(shadow, 'root:x:20400:0:99999:7:::\n', { mode: 0o600 });
    const port = await loopbackPort();
    const hostKey = join(root, 'hostkey'), clientKey = join(root, 'clientkey');
    for (const key of [hostKey, clientKey]) execFileSync('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-f', key]);
    const authorizedKeys = join(root, 'authorized_keys'), knownHosts = join(root, 'known_hosts');
    await writeFile(authorizedKeys, await readFile(`${clientKey}.pub`), { mode: 0o600 });
    await writeFile(knownHosts, `[127.0.0.1]:${port} ${await readFile(`${hostKey}.pub`, 'utf8')}`, { mode: 0o600 });
    const config = join(root, 'sshd_config'), clientConfig = join(root, 'ssh_config');
    await writeFile(config, `ListenAddress 127.0.0.1\nPort ${port}\nHostKey ${hostKey}\nPidFile ${root}/sshd.pid\nAuthorizedKeysFile ${authorizedKeys}\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nAllowUsers ${username}\nPermitRootLogin prohibit-password\nAllowTcpForwarding local\nAllowStreamLocalForwarding local\nPermitUserRC no\nPrintMotd no\nSetEnv ${['HOME', 'PATH', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_RUNTIME_DIR', 'HERDR_CONFIG_PATH'].map(key => `${key}=${env[key]}`).join(' ')}\n`);
    await writeFile(clientConfig, `Host beardr-loopback\n HostName 127.0.0.1\n Port ${port}\n User ${username}\nHost *\n UserKnownHostsFile ${knownHosts}\n GlobalKnownHostsFile /dev/null\n StrictHostKeyChecking yes\n IdentityFile ${clientKey}\n IdentitiesOnly yes\n BatchMode yes\n ConnectTimeout 1\n`);
    await writeFile(join(root, 'ssh'), `#!/bin/sh\nexec '${ssh}' -F '${clientConfig}' "$@"\n`, { mode: 0o700 });
    start('sshd', 'unshare', ['--map-auto', '--map-root-user', '--mount', '/bin/sh', '-ec',
      // Host root is unmapped inside this namespace. Give the fixture a sticky
      // /tmp owned by namespace root while preserving its shared loopback path.
      'exec 9< "$5"; mount -t tmpfs -o mode=1777 tmpfs /tmp; mkdir "$5"; ' +
      'mount -c --bind "/proc/$$/fd/9" "$5"; exec 9<&-; ' +
      'mount --bind "$1" /usr/share/empty.sshd; mount --bind "$2" /etc/shadow; ' +
      'mount -t devpts -o newinstance,ptmxmode=0666,mode=0620,gid=5 devpts /dev/pts; ' +
      'mount --bind /dev/pts/ptmx /dev/ptmx; exec "$3" -D -e -f "$4"',
      'fixture-sshd', privsep, shadow, sshd, config, root]);
    await until(async () => {
      try { return execFileSync(ssh, ['-F', clientConfig, 'beardr-loopback', 'printf SSH_READY'], { timeout: 1200, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }) === 'SSH_READY'; }
      catch { return false; }
    }, 'Temporary SSH server did not accept the temporary key; see sshd.log');

    const catalog = join(env.XDG_STATE_HOME!, 'herdr/client');
    await mkdir(catalog, { recursive: true });
    await writeFile(join(catalog, 'endpoints.json'), JSON.stringify({ version: 1, ssh: [{ id, label, target: 'beardr-loopback', session, enabled: true }] }));
    env.HERDR_PLUGIN_CONFIG_DIR = join(root, 'plugin');
    policy = join(env.HERDR_PLUGIN_CONFIG_DIR, 'env');
    await mkdir(env.HERDR_PLUGIN_CONFIG_DIR, { mode: 0o700 });
    await writeFile(policy, `BEARDR_ALLOWED_MACHINES=${id}\n`, { mode: 0o600 });
  }, '/tmp');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (process.argv.includes('--remote')) await testRemoteGraphics(process.argv.includes('--visibility'));
  else if (process.argv.includes('--focus')) await testViewedTabGraphics();
  else if (process.argv.includes('--compression')) await testGraphicsCompression();
  else await testGatewayGraphics();
}
