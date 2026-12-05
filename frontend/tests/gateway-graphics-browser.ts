import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { connect as connectTls } from 'node:tls';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as pause } from 'node:timers/promises';
import { chromium, type Page } from 'playwright';
import { withGateway } from './gateway-fixture.ts';
import { closeSettings, openSettings } from './sidebar-browser.ts';
import type { PaneInfo } from '../src/transport.ts';

const evidence = fileURLToPath(new URL('../../spike/output/images/', import.meta.url));
const red = 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAQCAYAAAArij59AAAAFUlEQVR4nGP4z8DwHx9mGFUwkhQAAAl5/wH+h3K7AAAAAElFTkSuQmCC';
const green = 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAQCAYAAAArij59AAAAEUlEQVR4nGNg+E8AjioYSQoAier/AdNeNK4AAAAASUVORK5CYII=';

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
  return page.locator('#terminal canvas').first().evaluate((el: HTMLCanvasElement) => {
    const { data } = el.getContext('2d')!.getImageData(0, 0, el.width, el.height);
    const result = { red: 0, green: 0, greenBottom: -1, x: -1, y: -1, inkInRed: 0, inkInGreen: 0 };
    const bounds = Array.from({ length: 2 }, () => [Infinity, Infinity, -1, -1]);
    for (let i = 0; i < data.length; i += 4) {
      const [r, g, b] = [data[i], data[i + 1], data[i + 2]];
      const red = r > 245 && g < 10 && b < 10;
      const green = r < 10 && g > 245 && b < 10;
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
  });
}

export async function testGatewayGraphics() {
  await withGateway(evidence, async ({ origin, root, herdr, rpc, stopGateway, startGateway }) => {
    const first = JSON.parse(herdr('api', 'snapshot')).result.snapshot.focused_pane_id as string;
    herdr('pane', 'split', '--pane', first, '--direction', 'right');
    const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
      args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
        ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
    try {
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
          // This synthetic frame has no corresponding server ACK window.
          const ws = latest!;
          const send = ws.send;
          ws.send = () => {};
          try { ws.dispatchEvent(new MessageEvent('message', { data })); } finally { ws.send = send; }
        } });
        window.WebSocket = new Proxy(window.WebSocket, {
          construct(target, args: ConstructorParameters<typeof WebSocket>) {
            const socket = new target(...args);
            const path = new URL(socket.url).pathname;
            if (path === '/api/ws') terminal = socket;
            if (path === '/api/graphics') {
              latest = socket;
              socket.addEventListener('message', event => {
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
      const pending = page.waitForResponse('**/api/panes');
      await page.goto(`https://owner.${origin}/`);
      const panes = await (await pending).json() as PaneInfo[];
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
      await until(async () => (await colors(page)).y === initial.y, 'Image did not return after opt-in');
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
      // Draw past the original 38-row pane after the browser is made tall.
      await page.setViewportSize({ width: 390, height: 1400 });
      const dimension = page.locator('#dimensions');
      await until(async () => Number((await dimension.textContent())?.split('×')[1]) > 45, 'Expected a tall attach PTY');
      await until(async () => {
        const layout = JSON.parse(herdr('pane', 'layout', '--pane', target.paneId)).result.layout;
        return layout.area.height > 45 && (await page.locator('#inline-images-status').textContent()) === '';
      }, 'Graphics did not fit the tall attach');
      const portraitRows = join(root, 'portrait-rows');
      await until(async () => {
        herdr('pane', 'run', target.paneId, `stty size > '${portraitRows}'`);
        return Number((await readFile(portraitRows, 'utf8').catch(() => '')).split(' ')[0]) > 45;
      }, 'Herdr did not resize the tall attach PTY');
      herdr('pane', 'run', target.paneId, `printf '\\033[43;2H${kitty(3, 0, green)}\\033[1;1H'`);
      await until(async () => (await colors(page)).greenBottom > 42 * 17, 'Kitty image below the initial pane boundary was not drawn');
      await page.screenshot({ path: `${evidence}inline-images-portrait.png` });
      await page.setViewportSize({ width: 980, height: 680 });
      await until(async () => (await colors(page)).green > 50, 'Image missing after returning to landscape');
      await changeImages(false);
      await until(async () => { const c = await colors(page); return c.red === 0 && c.green === 0; }, 'Image survived opt-out');
      assert.equal(await page.evaluate(() => localStorage.getItem('beardr.inline-images.v1')), 'false');
      await noPong(origin, target.terminalId);
      assert.deepEqual(errors, []);
      console.log('images: opt-in, PNG layering, scroll, font/viewport resize, pinch, pane switch, opt-out', JSON.stringify({ before, during, after }));
    } finally { await browser.close(); }
  });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await testGatewayGraphics();
