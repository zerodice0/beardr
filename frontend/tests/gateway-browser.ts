import assert from 'node:assert/strict';
import { createHash, X509Certificate } from 'node:crypto';
import { mkdir, readFile, realpath, rm, stat, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as pause } from 'node:timers/promises';
import { chromium, type Page, type WebSocketRoute } from 'playwright';
import type { PaneInfo } from '../src/transport.ts';
import { binaryOutputFrame, decodeGatewayFrame } from './gateway-frames.ts';
import { withGateway, type PrepareGateway } from './gateway-fixture.ts';
import { closeSettings, openSettings } from './sidebar-browser.ts';
import { checkRenderedFont, recordTerminalFont } from './terminal-font-browser.ts';
import { testGatewayGraphics } from './gateway-graphics-browser.ts';
import { testGatewayVisibility } from './gateway-visibility-browser.ts';

const evidence = fileURLToPath(new URL('../../spike/output/web-gateway/', import.meta.url));
const reconnectEvidence = fileURLToPath(new URL('../../spike/output/reconnect/', import.meta.url));
const fontEvidence = fileURLToPath(new URL('../../spike/output/font/', import.meta.url));
const pasteEvidence = fileURLToPath(new URL('../../spike/output/paste/', import.meta.url));
const image = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jaxsAAAAASUVORK5CYII=', 'base64');
type Frame = { type: string; id?: number; offset?: number; data?: string; keys?: string[]; cols?: number; rows?: number; role?: string;
  hostId?: string; terminalId?: string; focus?: boolean; inputPipeline?: boolean; binaryOutput?: boolean; binary?: boolean; code?: string; scroll?: { action: string; steps?: number } };
const ready = (page: Page) => page.locator('#connection-indicator[data-ready="true"]').waitFor();
const observe = (page: Page) => {
  const sent: Frame[] = [], received: Frame[] = [];
  let sockets = 0;
  page.on('websocket', ws => {
    if (new URL(ws.url()).pathname !== '/api/ws') return;
    sockets++;
    ws.on('framesent', event => sent.push(JSON.parse(event.payload.toString())));
    ws.on('framereceived', event => received.push(decodeGatewayFrame<Frame>(event.payload)));
  });
  return { sent, received, get sockets() { return sockets; }, output(from = 0) {
    return Buffer.concat(received.slice(from).filter(frame => frame.type === 'snapshot' || frame.type === 'pty-data')
      .map(frame => Buffer.from(frame.data ?? '', 'base64'))).toString('utf8');
  } };
};
async function until(condition: () => unknown, message: string, timeout = 8500) {
  const end = Date.now() + timeout;
  do { if (await condition()) return; await pause(25); } while (Date.now() < end);
  assert.fail(message);
}
async function installPasteModeFixture(page: Page, marker = 'BEARDR_PASTE_OFF') {
  // herdr 0.9.5 always enables bracketed paste on its outer attach. Replace a
  // disposable shell marker with an equally long DEC reset on the browser side.
  await page.addInitScript(marker => {
    const add = WebSocket.prototype.addEventListener;
    WebSocket.prototype.addEventListener = function (this: WebSocket, type: string,
      listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) {
      if (type !== 'message' || typeof listener !== 'function') return add.call(this, type, listener, options);
      add.call(this, type, event => {
        if (event instanceof MessageEvent && event.data instanceof ArrayBuffer && event.data.byteLength >= 9) {
          // Negotiated binary output: [u8 kind][u64 LE offset][bytes]. Same-length replacement keeps offsets.
          const copy = new Uint8Array(event.data.slice(0));
          let text = '';
          for (const byte of copy.subarray(9)) text += String.fromCharCode(byte);
          if (text.includes(marker)) {
            const replaced = text.replaceAll(marker, '\x1b[?2004l'.padEnd(marker.length));
            for (let i = 0; i < replaced.length; i++) copy[9 + i] = replaced.charCodeAt(i);
            return listener.call(this, new MessageEvent('message', { data: copy.buffer }));
          }
          return listener.call(this, event);
        }
        if (!(event instanceof MessageEvent) || typeof event.data !== 'string') return listener.call(this, event);
        const frame = JSON.parse(event.data);
        if (frame.type === 'snapshot' || frame.type === 'pty-data') {
          const bytes = atob(frame.data);
          if (bytes.includes(marker)) {
            frame.data = btoa(bytes.replaceAll(marker, '\x1b[?2004l'.padEnd(marker.length)));
            return listener.call(this, new MessageEvent('message', { data: JSON.stringify(frame) }));
          }
        }
        return listener.call(this, event);
      }, options);
    };
  }, marker);
}

async function paste(page: Page, text: string, source: 'paste' | 'beforeinput' = 'paste') {
  await page.locator('#terminal textarea').evaluate((el, { text, source }) => {
    el.focus();
    const data = new DataTransfer();
    data.setData('text/plain', text);
    el.dispatchEvent(source === 'paste' ? new ClipboardEvent('paste', { clipboardData: data, cancelable: true, bubbles: true })
      : new InputEvent('beforeinput', { inputType: 'insertFromPaste', dataTransfer: data, cancelable: true, bubbles: true }));
  }, { text, source });
}

async function pasteImage(page: Page, source: 'paste' | 'beforeinput') {
  await page.locator('#terminal textarea').evaluate((el, { bytes, source }) => {
    el.focus();
    const data = new DataTransfer();
    data.items.add(new File([new Uint8Array(bytes)], 'clipboard.png', { type: 'image/png' }));
    data.setData('text/plain', 'IMAGE_TEXT_MUST_NOT_BE_PASTED');
    el.dispatchEvent(source === 'paste' ? new ClipboardEvent('paste', { clipboardData: data, cancelable: true, bubbles: true })
      : new InputEvent('beforeinput', { inputType: 'insertFromPaste', dataTransfer: data, cancelable: true, bubbles: true }));
  }, { bytes: [...image], source });
}

const isImageUpload = (url: URL) => url.pathname === '/api/pane/image';

let lastPaneFixture: Parameters<PrepareGateway>[0];
const lastPaneEvidence = join(evidence, 'last-pane');
await withGateway(lastPaneEvidence, async ({ origin, herdr, root }) => {
  const focused = JSON.parse(herdr('api', 'snapshot')).result.snapshot.focused_pane_id as string;
  herdr('pane', 'split', '--pane', focused, '--direction', 'right');
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
    args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
  try {
    const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    const frames = observe(page);
    const url = `https://owner.${origin}/`;
    const listed = page.waitForResponse('**/api/catalog');
    await page.goto(url);
    const panes = (await (await listed).json()).panes as PaneInfo[];
    assert.equal(panes.length, 2);
    const [first, last] = panes;
    const attachments = (from: number) => frames.sent.slice(from).filter(frame => frame.type === 'attach' || frame.type === 'take-over')
      .map(({ type, hostId, terminalId, focus }) => ({ type, hostId, terminalId, focus }));
    const expectedAttach = (pane: PaneInfo, focus?: false) => ({ type: 'attach', hostId: pane.host.id, terminalId: pane.terminalId, focus });
    async function assertAttach(from: number, pane: PaneInfo, waitForState = () => ready(page), focus?: false) {
      const expected = expectedAttach(pane, focus);
      try {
        await until(() => attachments(from).length, 'No pane attachment was sent');
        await waitForState();
        assert.deepEqual(attachments(from), [expected]);
      } catch (error) {
        const path = join(lastPaneEvidence, 'attach-failure-frames.json');
        const trace = { from, expected, sockets: frames.sockets, sent: frames.sent, received: frames.received };
        await writeFile(path, JSON.stringify(trace, null, 2)).then(
          () => console.error(`Pane attachment frames saved to ${path}`),
          writeError => console.error(`Could not save pane attachment frames to ${path}:`, writeError),
        );
        throw error;
      }
    }
    await assertAttach(0, first);
    let from = frames.sent.length;
    await page.locator('.pane-choice[aria-current="false"]').click();
    await assertAttach(from, last);
    from = frames.sent.length;
    const sockets = frames.sockets;
    await page.locator('.pane-choice[aria-current="true"]').click();
    await until(() => frames.sent.slice(from).some(frame => frame.type === 'focus-pane'), 'Reselect did not request focus');
    assert.equal(frames.sockets, sockets);
    assert.deepEqual(attachments(from), []);

    from = frames.sent.length;
    // Simulate the history marker an automatic reload leaves for the next boot.
    await page.evaluate(() => history.replaceState({ ...history.state, beardrAutomaticReload: true }, ''));
    await page.reload();
    await assertAttach(from, last, undefined, false);
    from = frames.sent.length;
    await page.reload();
    await assertAttach(from, last);

    from = frames.sent.length;
    await page.locator('.pane-choice[aria-current="false"]').click();
    await assertAttach(from, first);
    const push = new URLSearchParams({ 'push-machine': last.host.id, 'push-pane': last.paneId });
    from = frames.sent.length;
    await page.goto(`${url}?${push}`);
    await assertAttach(from, last);
    assert.equal(page.url(), url);
    from = frames.sent.length;
    await page.reload();
    await assertAttach(from, last);
    console.log('last pane: reload restored the explicit choice; a push target took priority and became the last pane');

    const rollbackPage = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    try {
      let socket: WebSocketRoute | undefined;
      let probes = 0;
      let rolledBack = false;
      const sent: Frame[] = [];
      await rollbackPage.route('**/api/session', route => {
        if (!rolledBack) return route.continue();
        // The gateway is down during the first probe. The next one sees the old session format.
        if (++probes === 1) return route.fulfill({ status: 503, json: {} });
        return route.fulfill({ json: { role: 'owner', ownerAutoAuth: true } });
      });
      await rollbackPage.routeWebSocket('**/api/ws', ws => {
        socket = ws;
        ws.onMessage(async payload => {
          const frame: Frame = JSON.parse(payload.toString());
          sent.push(frame);
          if (rolledBack && (frame.focus !== undefined || frame.binaryOutput !== undefined || frame.type === 'focus-pane')) {
            ws.send(JSON.stringify({ type: 'error', code: 'error' }));
            await ws.close({ code: 1011, reason: 'error' });
          } else if (frame.type === 'attach') {
            // Answer in the output form the page negotiated.
            ws.send(frame.binaryOutput ? binaryOutputFrame(1, 0) : JSON.stringify({ type: 'snapshot', data: '', offset: 0, role: 'writer' }));
            // A connection that negotiated the input pipeline must be told its window (2 to 8).
            ws.send(JSON.stringify(frame.inputPipeline ? { type: 'input-ready', inputWindow: 8 } : { type: 'input-ready' }));
          }
        });
      });
      await rollbackPage.goto(url);
      await ready(rollbackPage);
      assert.ok(socket);
      let navigations = 0;
      rollbackPage.on('framenavigated', frame => { if (frame === rollbackPage.mainFrame()) navigations++; });
      rolledBack = true;
      await socket.close({ code: 1012, reason: 'gateway-stopping' });
      await until(() => sent.filter(frame => frame.type === 'attach').length >= 3, 'Rolled-back attach was not retried');
      await ready(rollbackPage);
      assert.deepEqual(sent.filter(frame => frame.type === 'attach').map(frame => frame.focus), [undefined, false, undefined]);
      // The stale capability list still offers binary output once; the refreshed list drops it.
      assert.deepEqual(sent.filter(frame => frame.type === 'attach').map(frame => frame.binaryOutput), [true, true, undefined]);
      assert.equal(probes, 2);
      const lastSocket = socket;
      await rollbackPage.locator('.pane-choice[aria-current="true"]').click();
      await pause(100);
      assert.equal(navigations, 0);
      assert.equal(socket, lastSocket);
      assert.ok(sent.every(frame => frame.type !== 'focus-pane'));
      console.log('rollback: an open page recovered from a strict old gateway without reloading or sending another unsupported frame');
    } finally { await rollbackPage.close(); }

    // A second gateway browser joins as observer. A native client makes herdr return attach_busy.
    await page.goto(`${url}api/build`);
    const attached = join(root, 'native-attached');
    const native = lastPaneFixture.start('native-attach', 'python3', ['-c', `
import fcntl, os, pty, signal, struct, sys, termios
child, fd = pty.fork()
if child == 0:
    fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 80, 0, 0))
    os.environ['HERDR_SOCKET_PATH'] = os.environ['BEARDR_HERDR_SOCKET']
    os.execvp('herdr', ['herdr', 'terminal', 'attach', sys.argv[1], '--takeover'])
signal.signal(signal.SIGTERM, lambda *_: os.close(fd))
seen = b''
try:
    while data := os.read(fd, 4096):
        if seen is None: continue
        seen += data
        if b'\\x1b[?2026h' in seen:
            open(sys.argv[2], 'w').close()
            seen = None
except OSError:
    if seen is not None:
        print(repr(seen), file=sys.stderr)
        raise
finally:
    os.waitpid(child, 0)
`, last.terminalId, attached]);
    await until(() => {
      assert.equal(native.exitCode, null, 'Native attach exited; see native-attach.log');
      return stat(attached).then(() => true, () => false);
    }, 'Native fixture never occupied the terminal');
    from = frames.sent.length;
    const received = frames.received.length;
    await page.goto(url);
    await assertAttach(from, last, async () => {
      await page.getByText('다른 클라이언트가 이 pane에 연결되어 있습니다.', { exact: true }).waitFor({ timeout: 8500 });
      await page.getByRole('button', { name: '연결 가져오기', exact: true }).waitFor({ timeout: 8500 });
      assert.ok(frames.received.slice(received).some(frame => frame.type === 'error' && frame.code === 'attach_busy'));
    });
    assert.equal(native.exitCode, null);
    assert.equal(native.signalCode, null);
    console.log('last pane: a native client kept its connection; reload showed attach_busy without sending take-over');
  } finally { await browser.close(); }
}, async fixture => { lastPaneFixture = fixture; });

await withGateway(evidence, async ({ origin, issueCode, issueQr, revokeQr, issueProbe, paneCwd, root, herdr, gatewayCli, killGateway, stopGateway, startGateway }) => {
  async function uploaded(page: Page, select: () => Promise<void>) {
    const response = page.waitForResponse(response => response.request().method() === 'POST' &&
      isImageUpload(new URL(response.url())));
    const [result] = await Promise.all([response, select()]);
    const payload = await result.json();
    assert.equal(result.status(), 200, JSON.stringify(payload));
    assert.equal(payload.usedFallback, false);
    assert.equal(dirname(payload.path), join(await realpath(paneCwd), '.beardr'));
    assert.match(payload.path, /\/paste-\d{8}-\d{6}-[a-f0-9]{12}\.png$/);
    assert.deepEqual(await readFile(payload.path), image);
    assert.equal(await readFile(join(dirname(payload.path), '.gitignore'), 'utf8'), '*\n');
    await page.getByText('입력 줄에 이미지 경로를 넣었습니다.').waitFor();
    return payload.path as string;
  }
  async function assertInputLine(page: Page, expected: string) {
    const recorded = join(paneCwd, 'input-line');
    await rm(recorded, { force: true });
    await page.locator('#terminal textarea').press('Control+G');
    for (let i = 0; i < 120; i++) {
      const line = await readFile(recorded, 'utf8').catch(error => {
        if (error.code !== 'ENOENT') throw error;
      });
      if (line !== undefined) {
        assert.equal(line, expected);
        return;
      }
      await pause(25);
    }
    assert.fail('The isolated shell did not record its unsubmitted input line');
  }
  // Chromium checks the service worker's certificate separately from the page.
  const cert = new X509Certificate(await readFile(join(root, 'cert.pem')));
  const spki = createHash('sha256').update(cert.publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${spki}`, '--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
  try {
    const errors: string[] = [];
    const owner = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    owner.setDefaultTimeout(9000);
    await installPasteModeFixture(owner);
    owner.on('pageerror', error => errors.push(error.message));
    const frames = observe(owner);
    const panes = owner.waitForResponse('**/api/catalog');
    const ownerSession = owner.waitForResponse('**/api/session');
    await owner.goto(`https://owner.${origin}/`);
    assert.equal((await (await ownerSession).json()).role, 'owner');
    const { panes: listed } = await (await panes).json();
    assert.equal(listed.length, 1);
    assert.equal(listed[0].host.label, 'Isolated test PC');
    assert.deepEqual([listed[0].workspace.label, typeof listed[0].workspace.number], ['Gateway test', 'number']);
    assert.equal(listed[0].cwdName, '한글 work');
    await ready(owner);
    assert.equal(frames.received.find(frame => frame.type === 'snapshot')?.role, 'writer');
    await until(() => frames.output().includes('BEARDR_READY$'), 'Disposable shell prompt missing');
    assert.equal(await owner.locator('.pane-choice').count(), 1);
    // The local machine is not named in the heading; its workspace is.
    assert.equal(await owner.locator('#pane-path').textContent(), 'Gateway test');
    console.log('owner: unaided authentication, pane list, attachment and shell prompt');
    console.log('renderer:', await owner.evaluate(() => {
      const gl = document.createElement('canvas').getContext('webgl');
      const info = gl?.getExtension('WEBGL_debug_renderer_info');
      return gl && info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : 'unavailable';
    }));
    await owner.screenshot({ path: `${evidence}owner-1440x900.png` });

    const [probeKey, probeNonce] = (await issueProbe()).split(' ');
    assert.match(probeKey, /^[0-9a-f]{32}$/);
    assert.match(probeNonce, /^[0-9a-f]{32}$/);
    assert.notEqual(probeKey, probeNonce);
    const buildProbes = await owner.evaluate(async key => {
      const url = `/api/build?probe=${key}`;
      const first = await fetch(url);
      const replay = await fetch(url);
      return { first: first.status, body: await first.json(), replay: replay.status };
    }, probeKey);
    assert.equal(buildProbes.first, 200);
    assert.equal(buildProbes.body.nonce, probeNonce);
    assert.equal(buildProbes.replay, 404);
    console.log('HTTPS build probe: control-socket nonce matched once and replay was denied');

    assert.equal(await owner.evaluate(async () =>
      (await fetch('/manifest.webmanifest')).headers.get('content-type')), 'application/manifest+json');
    await openSettings(owner);
    const togglePush = owner.locator('#push-toggle');
    await togglePush.waitFor();
    await until(() => togglePush.isEnabled(), 'The service worker did not activate');
    assert.equal(await owner.evaluate(async () => new URL((await navigator.serviceWorker.ready).active!.scriptURL).pathname), '/sw.js');
    await closeSettings(owner);

    const clipSentAt = frames.sent.length;
    let releaseImage!: () => void;
    const heldImage = new Promise<void>(resolve => { releaseImage = resolve; });
    let imageIntercepted = false;
    await owner.route(isImageUpload, async route => {
      imageIntercepted = true;
      await heldImage;
      await route.continue();
    }, { times: 1 });
    const clipboardPath = await uploaded(owner, async () => {
      try {
        await owner.locator('#terminal textarea').focus();
        await owner.keyboard.insertText('before ');
        await pasteImage(owner, 'paste');
        // Confirm the POST is actually paused before exercising the busy path.
        await until(() => imageIntercepted, 'Image paste did not reach the upload route', 5000);
        await owner.getByText('이미지를 올리는 중입니다.').waitFor({ timeout: 2000 });
        await pasteImage(owner, 'paste');
        await owner.getByText('파일을 올리는 중이어서 두 번째 파일은 보내지 않았습니다.').waitFor({ timeout: 2000 });
        await owner.keyboard.insertText('after');
      } finally {
        releaseImage();
      }
    });
    assert.ok(frames.sent.slice(clipSentAt).every(frame => frame.type !== 'send-keys' && !frame.data?.includes('IMAGE_TEXT_MUST_NOT_BE_PASTED')));
    await assertInputLine(owner, `before @"${clipboardPath}" after`);
    await owner.locator('#terminal textarea').press('Control+U');
    await assertInputLine(owner, '');
    console.log('image paste: clipboard bytes saved and path inserted in input order');

    const enter = owner.locator('#keybar').getByRole('button', { name: 'Enter', exact: true });
    async function command(text: string) {
      const first = frames.sent.length;
      await owner.locator('#terminal textarea').focus();
      await owner.keyboard.insertText(text);
      await until(() => frames.sent.slice(first).some(frame => frame.type === 'input' && frame.data === text), 'Raw input missing');
      const raw = frames.sent.slice(first).find(frame => frame.type === 'input' && frame.data === text);
      await until(() => frames.received.some(frame => frame.type === 'input-accepted' && frame.id === raw?.id), 'Raw input not accepted');
      // Keep the shell command tests separate from the immediate-input smoke test below.
      const lastWord = text.match(/([A-Za-z0-9_]+)'?$/)?.[1];
      await until(() => lastWord && frames.output().includes(lastWord), 'Raw input not echoed by pane');
      await enter.click();
      await until(() => frames.sent.slice(first).some(frame => frame.type === 'send-keys' && frame.keys?.[0] === 'enter'), 'Logical Enter missing');
    }
    const editor = owner.locator('#terminal textarea');
    const view = owner.locator('.ghostty-composition-view');
    {
      const cdp = await owner.context().newCDPSession(owner);
      async function checkCompositionOrder(text: string, trigger: () => Promise<void>, line: string,
        afterCommit: ['input', string] | ['send-keys', string[]]) {
        await editor.focus();
        const first = frames.sent.length;
        const input = () => frames.sent.slice(first).filter(frame => frame.type === 'input' || frame.type === 'send-keys');
        await cdp.send('Input.imeSetComposition', { text, selectionStart: text.length, selectionEnd: text.length });
        await view.waitFor({ state: 'visible' });
        assert.equal(await view.textContent(), text);
        assert.deepEqual(input(), [], 'Preedit must stay in the browser');
        await trigger();
        await view.waitFor({ state: 'hidden' });
        await cdp.send('Input.imeSetComposition', { text: '', selectionStart: 0, selectionEnd: 0 });
        // Ctrl+G records the shell line through the same FIFO, so both actions and any duplicate have drained.
        await assertInputLine(owner, line);
        assert.deepEqual(input().map(({ type, data, keys }) => [type, data ?? keys]),
          [['input', text], afterCommit, ['send-keys', ['ctrl+g']]]);
        await editor.press('Control+E');
        await editor.press('Control+U');
        await assertInputLine(owner, '');
      }
      try {
        const latch = owner.locator('#keybar').getByRole('button', { name: 'Ctrl', exact: true });
        await latch.click();
        assert.equal(await latch.getAttribute('aria-pressed'), 'true');
        await checkCompositionOrder('한', async () => {
          const pad = owner.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
          await pad.click();
          await owner.locator('#direction-pad').getByRole('button', { name: '왼쪽', exact: true }).click();
          await pad.click();
          assert.equal(await latch.getAttribute('aria-pressed'), 'true');
          await latch.click();
        }, '한', ['send-keys', ['ctrl+left']]);
        console.log('IME order: one plain commit before one latched Ctrl+Left');
        await checkCompositionOrder('글', () => paste(owner, 'paste-ime'), '글paste-ime',
          ['input', '\x1b[200~paste-ime\x1b[201~']);
        console.log('IME order: one plain commit before one bracketed text paste');
      } finally { await cdp.detach(); }
    }

    // Save optional phone-size evidence from the real gateway and isolated herdr pane.
    const imeEvidence = process.env.BEARDR_IME_EVIDENCE;
    if (imeEvidence) {
      await mkdir(imeEvidence, { recursive: true });
      const desktopViewport = owner.viewportSize()!;
      const paneId = JSON.parse(herdr('api', 'snapshot')).result.snapshot.focused_pane_id as string;
      const readPane = () => herdr('pane', 'read', paneId, '--source', 'visible', '--raw');
      const requestedRow = Number(process.env.BEARDR_IME_ROW_HEIGHT ?? 0);
      const gridRowHeight = () => owner.locator('#terminal canvas').first().evaluate(canvas =>
        canvas.getBoundingClientRect().height / Number(document.querySelector('#dimensions')?.textContent?.split('×')[1]));
      const cdp = await owner.context().newCDPSession(owner);
      let fontSteps = 0;
      async function compose(label: string) {
        await editor.focus();
        const first = frames.sent.length;
        const input = () => frames.sent.slice(first).filter(frame => frame.type === 'input' || frame.type === 'send-keys');
        for (const [index, text] of ['ㄱ', '가', '간', '간다'].entries()) {
          await cdp.send('Input.imeSetComposition', { text, selectionStart: text.length, selectionEnd: text.length });
          await view.waitFor({ state: 'visible' });
          assert.equal(await view.textContent(), text);
          const layout = await view.evaluate(el => ({
            underline: getComputedStyle(el).boxShadow,
            width: el.getBoundingClientRect().width,
            cell: Number.parseFloat(getComputedStyle(el).minWidth),
            rowHeight: el.getBoundingClientRect().height,
            font: getComputedStyle(el).fontFamily,
          }));
          if (index === 0) console.log(`IME ${label}: ${layout.rowHeight}px rows, ${layout.font}`);
          if (requestedRow) assert.equal(layout.rowHeight, requestedRow);
          assert.match(layout.underline, /0px -1px 0px.*inset/);
          assert.ok(layout.width >= layout.cell * 2 * text.length, 'Hangul preedit must occupy two cells per syllable');
          await owner.screenshot({ path: join(imeEvidence!, `${label}-${index + 1}-preedit.png`) });
          assert.deepEqual(input(), [], 'Preedit must stay in the browser');
        }
        await cdp.send('Input.insertText', { text: '간다' });
        await view.waitFor({ state: 'hidden' });
        await until(() => input().some(frame => frames.received.some(ack => ack.type === 'input-accepted' && ack.id === frame.id)),
          'IME commit was not accepted');
        assert.deepEqual(input().map(({ type, data }) => [type, data]), [['input', '간다']]);
      }
      try {
        await owner.setViewportSize({ width: 390, height: 844 });
        // Capture the requested geometry using beardr's real font controls.
        if (requestedRow) {
          await openSettings(owner);
          try {
            let row = await gridRowHeight();
            while (row < requestedRow && fontSteps < 10) {
              await owner.locator('#font-larger').click();
              fontSteps++;
              await until(async () => await gridRowHeight() > row, 'Font resize did not increase row height');
              row = await gridRowHeight();
            }
          } finally { await closeSettings(owner); }
          assert.equal(await gridRowHeight(), requestedRow);
        }
        await command(String.raw`printf '\033[2J\033[H'; printf '%s\n' '┌────────────┐' '│ 한글  box  │' '├────────────┤' '└────────────┘' BOX_READY`);
        await until(() => {
          const lines = readPane().split('\n').map(line => line.trimEnd());
          return lines.includes('┌────────────┐') && lines.includes('└────────────┘') && lines.includes('BOX_READY');
        }, 'Box drawing fixture not displayed');
        await owner.getByText('입력 줄에 이미지 경로를 넣었습니다.').waitFor({ state: 'hidden' });
        await owner.screenshot({ path: join(imeEvidence, 'shell-box-lines.png') });
        await compose('shell');
        await assertInputLine(owner, '간다');
        await owner.screenshot({ path: join(imeEvidence, 'shell-committed.png') });
        await editor.press('Control+U');

        const pi = process.env.BEARDR_IME_PI;
        if (pi) {
          const agentDir = join(root, 'pi-ime');
          await mkdir(agentDir);
          await writeFile(join(agentDir, 'models.json'), JSON.stringify({ providers: { 'ime-fixture': {
            baseUrl: 'http://127.0.0.1:1/v1', api: 'openai-completions', apiKey: 'placeholder',
            models: [{ id: 'ime-offline' }],
          } } }));
          const quote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
          await command(`PI_CODING_AGENT_DIR=${quote(agentDir)} ${quote(pi)} --offline --no-session --no-extensions --no-skills --no-themes --no-prompt-templates --no-tools --provider ime-fixture --model ime-offline`);
          await until(() => readPane().split('\n').some(line => line.includes('ime-offline') && !line.includes('--model')),
            'Isolated pi prompt not ready');
          await compose('pi');
          await until(() => readPane().includes('간다'), 'Pi did not echo the commit');
          assert.equal(readPane().match(/간다/g)?.length, 1);
          await owner.screenshot({ path: join(imeEvidence, 'pi-committed.png') });
          // Clear the pi editor and exit. Never send Enter to the prompt.
          await editor.press('Control+C');
          const exiting = frames.received.length;
          await editor.press('Control+D');
          await until(() => frames.output(exiting).includes('BEARDR_READY$'), 'Pi did not return to the shell');
        }
        console.log(`IME: Chromium CDP preedit stayed local; one commit reached ${pi ? 'shell and pi' : 'the shell'}`);
      } finally {
        await cdp.detach();
        await owner.setViewportSize(desktopViewport);
        if (fontSteps > 0) {
          await openSettings(owner);
          try {
            for (; fontSteps > 0; fontSteps--) await owner.locator('#font-smaller').click();
          } finally { await closeSettings(owner); }
        }
      }
    }
    await command("printf '%s%s\\n' 'GW_' 'OUTPUT'");
    await until(() => frames.output().includes('GW_OUTPUT'), 'Terminal command output missing');
    console.log('input: raw terminal input and key-bar logical Enter round trip');

    // A real end-to-end smoke test; the fake herdr test checks RPC routing and order deterministically.
    const captureAt = frames.received.length;
    await command('beardr-order');
    await until(() => frames.output(captureAt).includes('ORDER_CAPTURE_READY'), 'Raw pane fixture not ready');
    const orderAt = frames.sent.length;
    // The client queues at most 64 unsent inputs, so send eight pairs (16 inputs) at a time and wait
    // for the gateway to accept every one before the next batch. All 80 pairs are still sent in order.
    const orderInputs = () => frames.sent.slice(orderAt).filter(frame => frame.type === 'input' || frame.type === 'send-keys');
    await owner.locator('#terminal textarea').evaluate(input => input.focus());
    for (let first = 0; first < 80; first += 8) {
      await owner.locator('#terminal textarea').evaluate((input, first) => {
        for (let i = first; i < first + 8; i++) {
          input.dispatchEvent(new InputEvent('beforeinput', {
            inputType: 'insertText', data: `x${String(i).padStart(3, '0')}`, bubbles: true, cancelable: true,
          }));
          input.dispatchEvent(new KeyboardEvent('keydown', {
            key: 'Enter', code: 'Enter', shiftKey: true, bubbles: true, cancelable: true,
          }));
        }
      }, first);
      await until(() => {
        const batch = orderInputs();
        return batch.length >= (first + 8) * 2 && batch.every(frame => frames.received.some(ack => ack.type === 'input-accepted' && ack.id === frame.id));
      }, `Gateway did not accept input pairs ${first}-${first + 7}`);
    }
    await until(() => /ORDER_CAPTURE_(OK|MISMATCH)/.test(frames.output(captureAt)),
      'Pane did not receive 80 raw + logical input pairs');
    assert.ok(frames.output(captureAt).includes('ORDER_CAPTURE_OK'), frames.output(captureAt).match(/ORDER_CAPTURE_MISMATCH[^\r\n]*/)?.[0]);
    const ordered = orderInputs();
    assert.equal(ordered.filter(frame => frame.type === 'send-keys' && frame.keys?.[0] === 'shift+enter').length, 80);
    console.log('input order smoke: pane received 80 raw text + logical Shift+Enter pairs in order');

    const resizeAt = frames.sent.length;
    const sizeOutput = frames.received.length;
    const before = await owner.locator('#dimensions').textContent();
    await owner.setViewportSize({ width: 1060, height: 720 });
    await until(() => frames.sent.slice(resizeAt).some(frame => frame.type === 'resize' && `${frame.cols}×${frame.rows}` !== before), 'Resize frame missing');
    const lastSize = frames.sent.findLast(frame => frame.type === 'resize');
    // herdr redraws the newly sized grid. Check the last row and its width in the remote redraw.
    await until(() => frames.output(sizeOutput).includes(`\x1b[${lastSize?.rows};1H${' '.repeat(lastSize?.cols ?? 0)}\x1b`), 'Resized grid not returned by herdr');
    const barSizes = [];
    for (const expanded of [false, true]) {
      const sentAt = frames.sent.length;
      const receivedAt = frames.received.length;
      await owner.locator('#toggle-keybar').click();
      await until(() => frames.sent.slice(sentAt).some(frame => frame.type === 'resize'), 'Key bar resize did not reach the gateway');
      const resize = frames.sent.slice(sentAt).find(frame => frame.type === 'resize')!;
      await until(() => frames.output(receivedAt).includes(`\x1b[${resize.rows};1H${' '.repeat(resize.cols ?? 0)}\x1b`), 'Key bar resize did not redraw the herdr grid');
      await pause(200);
      assert.equal(frames.sent.slice(sentAt).filter(frame => frame.type === 'resize').length, 1);
      assert.equal(await owner.locator('#toggle-keybar').getAttribute('aria-expanded'), String(expanded));
      assert.equal(resize.cols, lastSize?.cols);
      barSizes.push(resize.rows ?? 0);
    }
    assert.ok(barSizes[0] > barSizes[1]);
    assert.equal(barSizes[1], lastSize?.rows);
    console.log('resize: herdr redraw matches the browser grid; collapsing and expanding the key bar each sends one resize');

    for (const [source, suffix] of [['paste', 'abc'], ['beforeinput', 'def']] as const) {
      const testText = `a\x1b[201~b\x01\x9b${suffix}`;
      const start = frames.sent.length;
      await paste(owner, testText, source);
      await until(() => frames.sent.slice(start).some(frame => frame.type === 'input'), `No input for ${source}`);
      const frame = frames.sent.slice(start).find(frame => frame.type === 'input');
      assert.equal(frame?.data, `\x1b[200~a[201~b${suffix}\x1b[201~`);
      await until(() => frames.output().includes(`a[201~b${suffix}`), 'Sanitized paste not echoed');
      const clear = frames.sent.length;
      await owner.locator('#terminal textarea').press('Control+U');
      await until(() => frames.sent.slice(clear).some(frame => (frame.type === 'input' && frame.data === '\x15') ||
        (frame.type === 'send-keys' && frame.keys?.[0] === 'ctrl+u')), 'Line clear was not sent');
    }
    const beforeLargePaste = frames.sent.filter(frame => frame.type === 'input').length;
    await paste(owner, '🙂'.repeat(70_000));
    await owner.getByText('붙여넣을 텍스트가 32 KiB를 넘어 보내지 않았습니다. 나눠서 붙여넣으세요.').waitFor();
    assert.equal(frames.sent.filter(frame => frame.type === 'input').length, beforeLargePaste);
    await ready(owner);
    console.log('paste: clipboard and beforeinput strip controls; oversized paste is rejected without disconnect');

    const bracketedAt = frames.sent.length;
    await paste(owner, '  \n ');
    await until(() => frames.sent.slice(bracketedAt).some(frame => frame.data === '\x1b[200~  \n \x1b[201~'), 'Bracketed multiline paste was not sent directly');
    const dialogName = '줄바꿈이 있는 텍스트 붙여넣기';
    assert.equal(await owner.getByRole('alertdialog', { name: dialogName }).isVisible(), false);
    const clearAt = frames.received.length;
    await owner.locator('#terminal textarea').press('Control+C');
    await until(() => frames.output(clearAt).includes('BEARDR_READY$'), 'Shell prompt missing after clearing bracketed paste');
    const disableAt = frames.received.length;
    await command("printf '%s%s\\n' 'BEARDR_' 'PASTE_OFF'");
    await until(() => frames.output(disableAt).includes('BEARDR_PASTE_OFF'), 'Paste-mode fixture marker missing');
    const dialog = owner.getByRole('alertdialog', { name: dialogName });
    const cancelPaste = dialog.getByRole('button', { name: '취소' });
    const singleAt = frames.sent.length;
    await paste(owner, ' ');
    await until(() => frames.sent.slice(singleAt).some(frame => frame.data === '\x1b[200~ \x1b[201~'), 'Single-line paste needs no confirmation');
    const statusAt = frames.sent.length;
    await paste(owner, ':\r\n:\r:\n');
    await dialog.waitFor();
    assert.equal(await cancelPaste.evaluate(el => el === document.activeElement), true);
    await owner.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    assert.ok(!frames.sent.slice(statusAt).some(frame => frame.type === 'input'));
    await paste(owner, ':\r\n:\r:\n');
    await dialog.waitFor();
    await owner.keyboard.press('Tab');
    const confirmPaste = dialog.getByRole('button', { name: '붙여넣기', exact: true });
    assert.equal(await confirmPaste.evaluate(el => el === document.activeElement), true);
    assert.ok(!frames.sent.slice(statusAt).some(frame => frame.type === 'input'));
    await owner.keyboard.press('Enter');
    await dialog.waitFor({ state: 'hidden' });
    const confirmed = '\x1b[200~:\r:\r:\r\x1b[201~';
    await until(() => frames.sent.slice(statusAt).some(frame => frame.data === confirmed), 'Confirmed paste must send CR for each line break');
    assert.deepEqual(frames.sent.slice(statusAt).filter(frame => frame.type === 'input').map(frame => frame.data), [confirmed]);
    console.log('paste: bracketed multiline and unbracketed single-line paste immediately; Escape cancels, Tab and Enter confirm');

    const mobile = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 390, height: 844 },
      isMobile: true, hasTouch: true });
    mobile.setDefaultTimeout(9000);
    await recordTerminalFont(mobile);
    const fontResponses: { status: number; mime: string }[] = [];
    mobile.on('response', response => {
      if (response.request().resourceType() === 'font') {
        fontResponses.push({ status: response.status(), mime: response.headers()['content-type'] });
      }
    });
    // The owner's marker can reappear in the mobile client's replay or resize redraw.
    const mobilePasteMarker = 'PHONE_PASTE_OFF';
    await installPasteModeFixture(mobile, mobilePasteMarker);
    mobile.on('pageerror', error => errors.push(error.message));
    const deviceFrames = observe(mobile);
    const revokedSecret = await issueQr();
    assert.match(revokedSecret, /^[A-Za-z0-9_-]{32}$/);
    assert.equal(await revokeQr(revokedSecret), 'ok');
    const code = await issueCode();
    assert.match(code, /^\d{6}$/);
    const deviceUrl = `https://device.${origin}/`;
    await mobile.goto(`${deviceUrl}#pair=${code}`); // An old six-digit QR must not submit the live manual code.
    assert.equal(new URL(mobile.url()).hash, '');
    await mobile.getByRole('heading', { name: '기기 페어링' }).waitFor();
    await mobile.goto(`${deviceUrl}#pair=${revokedSecret}`);
    await mobile.getByText('QR을 더 이상 사용할 수 없습니다.', { exact: false }).waitFor();
    assert.equal(await mobile.locator('#pair-code').inputValue(), '');
    assert.notEqual(await mobile.locator('#pair-code').getAttribute('aria-invalid'), 'true');
    const secret = await issueQr();
    assert.match(secret, /^[A-Za-z0-9_-]{32}$/);
    const pairEndpoint = '**/api/devices/pair';
    await mobile.route(pairEndpoint, async route => {
      const body = route.request().postDataJSON();
      assert.equal(body.secret, secret);
      assert.equal(body.code, undefined);
      await route.fulfill({ status: 429, json: { error: { code: 'identity_rate_limited' } }, headers: { 'Retry-After': '60' } });
    }, { times: 1 });
    await mobile.goto(`${deviceUrl}#pair=${secret}`);
    await mobile.getByText('Tailscale 신원 조회가 제한되었습니다.', { exact: false }).waitFor();
    assert.equal(new URL(mobile.url()).hash, '');
    assert.equal(await mobile.getByRole('button', { name: '기기 연결' }).isEnabled(), true);
    await mobile.locator('#pair-code').fill(code === '000000' ? '111111' : '000000');
    const pairButton = mobile.getByRole('button', { name: '기기 연결' });
    await mobile.route(pairEndpoint, route => route.fulfill({
      status: 403, json: { error: { code: 'pairing_not_open' } },
    }), { times: 1 });
    await pairButton.click();
    await mobile.getByText('PC의 herdr에서 beardr: Phone setup을 열어 새 QR이나 직접 입력 코드를 발급한 뒤 다시 시도하세요.').waitFor();
    assert.equal(await pairButton.isEnabled(), true);
    await pairButton.click();
    await mobile.getByText('코드가 틀렸습니다. 4회 더 시도할 수 있습니다.').waitFor();
    await mobile.screenshot({ path: `${evidence}pair-390x844.png` });
    // A QR is not a manual code attempt; do not wait out the manual backoff.
    await mobile.goto(`${deviceUrl}#pair=${secret}`);
    await mobile.getByText('보기 중 · 입력권 대기').waitFor();
    assert.equal(new URL(mobile.url()).hash, '');
    assert.equal(await mobile.getByRole('button', { name: '페어링된 기기' }).isHidden(), true);
    assert.equal(await mobile.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await mobile.locator('#pane-menu').click();
    assert.equal(await mobile.locator('.pane-choice').first().isVisible(), true);
    await mobile.locator('#close-drawer').click();
    await mobile.locator('#pane-drawer').waitFor({ state: 'hidden' });
    assert.ok(deviceFrames.received.some(frame => frame.type === 'snapshot' && frame.role === 'observer' && (frame.offset ?? 0) > 0));
    const cdp = await mobile.context().newCDPSession(mobile);
    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', ...points: { x: number; y: number; id: number }[]) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points });
    const terminalBox = await mobile.locator('#terminal').boundingBox();
    assert.ok(terminalBox && terminalBox.height > 250);
    const x = terminalBox.x + terminalBox.width / 2, top = terminalBox.y + 40, bottom = terminalBox.y + terminalBox.height - 60;
    async function swipe(from: number, to: number, dx = 0) {
      await touch('touchStart', { x, y: from, id: 1 });
      for (let i = 1; i <= 8; i++) await touch('touchMove', { x: x + dx * i / 8, y: from + (to - from) * i / 8, id: 1 });
      await touch('touchEnd');
    }
    const button = mobile.getByRole('button', { name: '맨 아래로', exact: true });
    const observerAt = deviceFrames.sent.length;
    await swipe(top, bottom);
    assert.ok(!deviceFrames.sent.slice(observerAt).some(frame => frame.type === 'scroll'));
    assert.equal(await button.isHidden(), true);
    await mobile.getByRole('button', { name: '연결 가져오기' }).click();
    await ready(mobile);
    await owner.getByText('다른 클라이언트가 연결을 가져갔습니다.').waitFor();
    await mobile.screenshot({ path: `${evidence}device-390x844.png` });

    const beforeScrollLoad = deviceFrames.sockets;
    const scrollNav = await mobile.evaluate(() => performance.timeOrigin);
    const scrollInput = mobile.locator('#terminal textarea');
    const resetAt = deviceFrames.received.length;
    await scrollInput.press('Control+C');
    await until(() => deviceFrames.output(resetAt).includes('BEARDR_READY$'), 'Shell prompt missing before the scroll fixture');
    async function runScrollFixture(command: string, marker: string) {
      const inputAt = deviceFrames.sent.length;
      const outputAt = deviceFrames.received.length;
      await scrollInput.focus();
      await mobile.keyboard.insertText(command);
      await until(() => deviceFrames.sent.slice(inputAt).some(frame => frame.type === 'input' && frame.data === command),
        `Fixture command not sent: ${command}`);
      await scrollInput.press('Enter');
      await until(() => deviceFrames.output(outputAt).includes(marker), `Fixture output missing: ${marker}`);
    }
    const beforeDpadOutput = deviceFrames.received.length;
    await runScrollFixture('beardr-dpad', 'DPAD_CAPTURE_READY');
    const pad = mobile.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
    await pad.scrollIntoViewIfNeeded();
    const padBox = await pad.boundingBox();
    assert.ok(padBox);
    const padX = padBox.x + padBox.width / 2, padY = padBox.y + padBox.height / 2;
    const directionAt = deviceFrames.sent.length;
    await touch('touchStart', { x: padX, y: padY, id: 1 });
    try { await touch('touchMove', { x: padX - 45, y: padY, id: 1 }); }
    finally { await touch('touchEnd'); }
    assert.equal(await pad.getAttribute('aria-expanded'), 'false');
    await until(() => deviceFrames.sent.slice(directionAt).some(frame => frame.type === 'send-keys' && frame.keys?.[0] === 'left'),
      'Dragging the pad did not send a logical Left to the gateway');
    await pad.tap();
    const overlay = mobile.locator('#direction-pad');
    for (const name of ['Esc', 'Tab', 'Enter']) {
      await overlay.getByRole('button', { name, exact: true }).tap();
    }
    await pad.tap();
    const padInput = join(paneCwd, 'dpad-input');
    await until(() => stat(padInput).then(() => true, () => false), 'The isolated pane did not capture the pad input');
    assert.deepEqual(await readFile(padInput), Buffer.from('\x1b[D\x1b\t\r'));
    console.log('Directional pad: isolated pane received Left, Esc, Tab and Enter bytes');
    // The capture file is written before the child exits and Bash resumes reading input.
    await until(() => /DPAD_CAPTURE_READY[\s\S]*BEARDR_READY\$/.test(deviceFrames.output(beforeDpadOutput)),
      'Shell prompt missing after the directional pad fixture');
    await runScrollFixture('beardr-history', 'SCROLLBACK_FIXTURE_READY');
    const screen = mobile.locator('#terminal canvas');
    const livePixels = await screen.screenshot();
    const printAt = deviceFrames.received.length;
    const downAt = deviceFrames.sent.length;
    await swipe(top, bottom);
    await button.waitFor();
    const wheelSteps = (from: number) => deviceFrames.sent.slice(from)
      .filter(frame => frame.scroll?.action === 'wheel').map(frame => frame.scroll?.steps ?? 0);
    assert.ok(wheelSteps(downAt).some(steps => steps > 0));
    const [buttonBox, topbar, keyDeck, banner] = await Promise.all([
      button.boundingBox(), mobile.locator('.topbar').boundingBox(), mobile.locator('.key-deck').boundingBox(),
      mobile.locator('#connection-banner').boundingBox(),
    ]);
    assert.ok(buttonBox && topbar && keyDeck);
    assert.ok(buttonBox.y >= topbar.y + topbar.height && buttonBox.y + buttonBox.height <= keyDeck.y);
    assert.ok(!banner || buttonBox.y >= banner.y + banner.height);
    // Different prefixes identify changed history cells in differential ANSI frames.
    await until(() => deviceFrames.output(printAt).includes('AAAAAAAAAA'), 'Downward touch did not render earlier output');
    assert.notDeepEqual(await screen.screenshot({ path: `${evidence}touch-scrollback.png` }), livePixels);
    const upAt = deviceFrames.sent.length;
    await swipe(bottom, (top + bottom) / 2);
    await until(() => wheelSteps(upAt).some(steps => steps < 0), 'Upward touch did not scroll toward live output');
    await button.tap();
    await button.waitFor({ state: 'hidden' });
    const wheelAt = deviceFrames.sent.length;
    await mobile.mouse.move(x, top + 50);
    await mobile.mouse.wheel(0, -180);
    await button.waitFor();
    assert.ok(deviceFrames.sent.slice(wheelAt).some(frame => frame.scroll?.action === 'wheel' && (frame.scroll.steps ?? 0) > 0));
    await scrollInput.press('Control+U');
    await button.waitFor({ state: 'hidden' });
    // At the live bottom, an upward drag has nothing newer to show; a downward
    // drag scrolls history. Neither may reload the page or scroll the document.
    const liveAt = deviceFrames.sent.length;
    await swipe(bottom, top);
    await until(() => wheelSteps(liveAt).some(steps => steps < 0), 'Upward touch did not send a downward wheel at the bottom');
    assert.ok(wheelSteps(liveAt).every(steps => steps < 0));
    assert.equal(await button.isHidden(), true);
    assert.equal(deviceFrames.sockets, beforeScrollLoad);
    assert.equal(await mobile.evaluate(() => performance.timeOrigin), scrollNav);
    assert.equal(await mobile.evaluate(() => scrollY), 0);

    // Stop the preceding vertical coast and wait for the input FIFO before measuring the horizontal swipe.
    await assertInputLine(mobile, '');
    const horizontalAt = deviceFrames.sent.length;
    await swipe(top + 80, top + 85, 100);
    await assertInputLine(mobile, '');
    assert.ok(!deviceFrames.sent.slice(horizontalAt).some(frame => frame.scroll?.action === 'wheel'));
    const pinchAt = deviceFrames.sent.length;
    const pinchSize = await mobile.locator('#dimensions').textContent();
    const center = top + 125;
    await touch('touchStart', { x: x - 30, y: center, id: 1 }, { x: x + 30, y: center, id: 2 });
    await touch('touchMove', { x: x - 60, y: center, id: 1 }, { x: x + 60, y: center, id: 2 });
    const readout = mobile.locator('#grid-readout.show');
    assert.equal(await readout.getAttribute('data-mode'), 'pinch');
    assert.equal(await mobile.locator('#dimensions').isHidden(), true);
    await touch('touchEnd');
    assert.equal(await readout.getAttribute('data-mode'), 'grid');
    assert.equal(await mobile.locator('#dimensions').isVisible(), true);
    await until(() => deviceFrames.sent.slice(pinchAt).some(frame => frame.type === 'resize'), 'Pinch did not change terminal dimensions');
    assert.notEqual(await mobile.locator('#dimensions').textContent(), pinchSize);
    assert.ok(!deviceFrames.sent.slice(pinchAt).some(frame => frame.scroll?.action === 'wheel'));
    const restoreAt = deviceFrames.sent.length;
    await touch('touchStart', { x: x - 60, y: center, id: 1 }, { x: x + 60, y: center, id: 2 });
    await touch('touchMove', { x: x - 30, y: center, id: 1 }, { x: x + 30, y: center, id: 2 });
    await touch('touchEnd');
    await until(() => deviceFrames.sent.slice(restoreAt).some(frame => frame.type === 'resize'), 'Reverse pinch did not change terminal dimensions');
    await runScrollFixture('beardr-scroll-app', 'WHEEL_APP_READY');
    await mobile.mouse.move(x, top + 50);
    await mobile.mouse.wheel(0, -140);
    const capture = join(paneCwd, 'wheel-app-input');
    await until(() => stat(capture).then(() => true, () => false), 'Alternate-screen fixture did not report the result');
    const appInput = await readFile(capture, 'utf8');
    assert.ok(/\[<64;\d+;\d+M/u.test(appInput), `Wheel did not reach the app as an SGR mouse report: ${JSON.stringify(appInput)}`);
    assert.equal(await button.isHidden(), true);
    await cdp.detach();
    console.log('scroll: observer blocked; dragging down showed history, dragging up returned toward live output; wheel, bottom, typing, no reload, horizontal drag, pinch and alternate-screen app verified');

    await mobile.locator('#terminal textarea').press('Control+U');
    const phoneClipboardPath = await uploaded(mobile, () => pasteImage(mobile, 'beforeinput'));
    await assertInputLine(mobile, `@"${phoneClipboardPath}" `);
    await mobile.locator('#terminal textarea').press('Control+U');
    const pickerAt = deviceFrames.sent.length;
    const pickerSizeBefore = await mobile.locator('#dimensions').textContent();
    const pickerPath = await uploaded(mobile, async () => {
      const [chooser] = await Promise.all([
        mobile.waitForEvent('filechooser', { timeout: 5000 }),
        mobile.getByRole('button', { name: '이미지·영상 첨부' }).tap({ timeout: 5000 }),
      ]);
      await chooser.setFiles({ name: 'chosen.png', mimeType: 'image/png', buffer: image });
    });
    assert.notEqual(pickerPath, phoneClipboardPath);
    await assertInputLine(mobile, `@"${pickerPath}" `);
    await mobile.locator('#terminal textarea').press('Control+U');
    const mp4 = Buffer.concat([Buffer.from([0, 0, 0, 24]), Buffer.from('ftypisom'), Buffer.alloc(4), Buffer.from('isommp41'), Buffer.alloc(2 * 1024 * 1024)]);
    const videoResponse = mobile.waitForResponse(response => response.request().method() === 'POST' && isImageUpload(new URL(response.url())));
    const [videoChooser] = await Promise.all([
      mobile.waitForEvent('filechooser', { timeout: 5000 }),
      mobile.getByRole('button', { name: '이미지·영상 첨부' }).tap({ timeout: 5000 }),
    ]);
    await videoChooser.setFiles({ name: 'clip.mp4', mimeType: 'video/mp4', buffer: mp4 });
    const video = await videoResponse;
    const videoPayload = await video.json();
    assert.equal(video.status(), 200, JSON.stringify(videoPayload));
    assert.match(new URL(video.url()).search, /kind=video/);
    assert.match(videoPayload.path, /\/paste-\d{8}-\d{6}-[a-f0-9]{12}\.mp4$/);
    assert.deepEqual(await readFile(videoPayload.path), mp4);
    await mobile.getByText('입력 줄에 영상 경로를 넣었습니다.').waitFor();
    await assertInputLine(mobile, `@"${videoPayload.path}" `);
    await mobile.locator('#terminal textarea').press('Control+U');
    const mkvResponse = mobile.waitForResponse(response => response.request().method() === 'POST' && isImageUpload(new URL(response.url())));
    const [mkvChooser] = await Promise.all([
      mobile.waitForEvent('filechooser', { timeout: 5000 }),
      mobile.getByRole('button', { name: '이미지·영상 첨부' }).tap({ timeout: 5000 }),
    ]);
    await mkvChooser.setFiles({ name: 'clip.webm', mimeType: 'video/webm', buffer: Buffer.concat([Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 0x8b, 0x42, 0x82, 0x88]), Buffer.from('matroska')]) });
    const mkv = await mkvResponse;
    assert.equal(mkv.status(), 415);
    assert.equal((await mkv.json()).error.code, 'invalid_video_format');
    const unsupported = mobile.getByText('MP4, MOV, WebM만 영상으로 첨부할 수 있습니다.');
    await unsupported.waitFor();
    const attachButton = mobile.getByRole('button', { name: '이미지·영상 첨부' });
    const [unsupportedChooser] = await Promise.all([
      mobile.waitForEvent('filechooser', { timeout: 5000 }), attachButton.tap(),
    ]);
    await unsupported.waitFor({ state: 'hidden' });
    await unsupportedChooser.setFiles({ name: 'clip.mkv', mimeType: 'application/x-matroska', buffer: Buffer.from('MKV') });
    await unsupported.waitFor();
    await unsupported.waitFor({ state: 'hidden' });
    await mobile.locator('#terminal').evaluate(element => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File(['MKV'], 'clip.mkv'));
      element.dispatchEvent(new DragEvent('drop', { dataTransfer, bubbles: true, cancelable: true }));
    });
    await unsupported.waitFor();
    await mkdir(pasteEvidence, { recursive: true });
    await mobile.screenshot({ path: join(pasteEvidence, 'attachment-390x844.png') });
    await mobile.getByText('입력 줄에 이미지 경로를 넣었습니다.').waitFor({ state: 'hidden' });
    assert.equal(await mobile.locator('#dimensions').textContent(), pickerSizeBefore);
    assert.ok(!deviceFrames.sent.slice(pickerAt).some(frame => frame.type === 'resize'));
    console.log('image: clipboard, mobile picker, quoted paths, busy notice and no resize on notice dismissal');

    // Print glyphs in the isolated shell rather than in the browser fixture.
    const mobileInput = mobile.locator('#terminal textarea');
    await mobileInput.press('Control+U');
    await mobile.keyboard.insertText(String.raw`printf '\033[2J\033[H\033[32mPowerline \ue0b0 Nerd \uf015\033[0m\nRegular: \ud55c\uae00\n\033[1mBold: \uad75\uac8c \ue0b0 \uf015\033[0m\n'`);
    await mobileInput.press('Enter');
    await checkRenderedFont(mobile);
    assert.deepEqual(fontResponses, Array(2).fill({ status: 200, mime: 'font/woff2' }));
    const transfer = await mobile.evaluate(() => (performance.getEntriesByType('resource') as PerformanceResourceTiming[])
      .filter(entry => entry.name.endsWith('.woff2')).map(({ name, transferSize, encodedBodySize }) =>
        ({ file: new URL(name).pathname.split('/').at(-1), transferSize, encodedBodySize })));
    assert.equal(transfer.length, 2);
    assert.ok(transfer.every(entry => entry.transferSize > 0 && entry.encodedBodySize > 0));
    console.log('terminal fonts: both faces loaded before first measurement, glyphs painted, cold load:', JSON.stringify(transfer));
    await mkdir(fontEvidence, { recursive: true });
    await mobile.screenshot({ path: `${fontEvidence}d2coding-390x844.png` });

    const triggerOff = deviceFrames.received.length;
    await mobile.locator('#terminal textarea').press('Control+U');
    await mobile.keyboard.insertText("printf '%s%s\\n' 'PHONE_' 'PASTE_OFF'");
    await mobile.locator('#terminal textarea').press('Enter');
    await until(() => deviceFrames.output(triggerOff).includes(mobilePasteMarker), 'Mobile paste-mode marker missing');
    const mobilePasteAt = deviceFrames.sent.length;
    await paste(mobile, ':\n:\n', 'beforeinput');
    const mobileDialog = mobile.getByRole('alertdialog', { name: dialogName });
    await mobileDialog.waitFor();
    const box = await mobileDialog.boundingBox();
    assert.ok(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= 390 && box.y + box.height <= 844);
    await mobile.screenshot({ path: `${evidence}paste-390x844.png` });
    await mobileDialog.getByRole('button', { name: '취소' }).tap();
    await mobileDialog.waitFor({ state: 'hidden' });
    assert.deepEqual(deviceFrames.sent.slice(mobilePasteAt).filter(frame => frame.type === 'input'), []);
    await paste(mobile, ':\r\n:\n', 'beforeinput');
    await mobileDialog.getByRole('button', { name: '붙여넣기', exact: true }).tap();
    await until(() => deviceFrames.sent.slice(mobilePasteAt).some(frame => frame.data === '\x1b[200~:\r:\r\x1b[201~'),
      'Mobile confirmation did not send returns');
    await owner.getByRole('button', { name: '다시 가져오기' }).click();
    await ready(owner);
    await mobile.getByText('다른 클라이언트가 연결을 가져갔습니다.').waitFor();
    await mkdir(reconnectEvidence, { recursive: true });
    const mobileBanner = mobile.locator('#connection-banner');
    const takeover = mobileBanner.getByText('다른 클라이언트가 연결을 가져갔습니다.');
    const takeoverSockets = deviceFrames.sockets;
    await mobile.screenshot({ path: `${reconnectEvidence}takeover-390x844.png` });
    await mobile.evaluate(() => window.dispatchEvent(new Event('online')));
    await pause(750);
    assert.equal(deviceFrames.sockets, takeoverSockets);
    assert.equal(await takeover.isVisible(), true);
    assert.equal(await mobileBanner.getByRole('button', { name: '다시 가져오기' }).isVisible(), true);
    assert.ok(frames.sent.some(frame => frame.type === 'take-over'));
    assert.ok(deviceFrames.sent.some(frame => frame.type === 'take-over'));
    console.log('pairing: invalid QR, QR whois 429, 401 + 4 manual tries, QR removed, replay, 390×844, takeover');
    console.log('paste on 390×844: beforeinput requires confirmation; touch cancels or sends CR after confirmation');

    // Exercise hidden output and real server flow-control independently of the
    // five-second browser timer (tested with real time in the visibility fixture).
    // A loaded host may take longer to render the same PTY output.
    await owner.clock.install();
    await owner.clock.pauseAt(new Date(Date.now() + 1000));
    const beforeFlood = frames.received.length;
    const sentBeforeFlood = frames.sent.length;
    await owner.evaluate(() => {
      const raf = window.requestAnimationFrame;
      window.requestAnimationFrame = callback => document.hidden ? 0 : raf.call(window, callback);
      Object.defineProperty(document, 'visibilityState', { get: () => 'hidden', configurable: true });
      Object.defineProperty(document, 'hidden', { get: () => true, configurable: true });
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await command('beardr-flood');
    await until(() => frames.output(beforeFlood).includes('19048375'), 'Hidden tab stalled before the flood completed', 12000).catch(error => {
      console.error(JSON.stringify(frames.output(beforeFlood).slice(-1400)), frames.received.slice(-2).map(frame => frame.type));
      throw error;
    });
    await ready(owner);
    const outputFrames = frames.received.slice(beforeFlood).filter(frame => frame.type === 'pty-data');
    assert.ok(outputFrames.length > 5);
    const bytes = outputFrames.reduce((total, frame) => total + Buffer.from(frame.data ?? '', 'base64').length, 0);
    assert.ok(bytes > 256 * 1024, `Expected more than 256 KiB of output, got ${bytes} bytes`);
    assert.equal(frames.sent.slice(sentBeforeFlood).findLast(frame => frame.type === 'pty-ack')?.offset, outputFrames.at(-1)?.offset);
    await owner.evaluate(() => {
      Reflect.deleteProperty(document, 'hidden');
      Reflect.deleteProperty(document, 'visibilityState');
      document.dispatchEvent(new Event('visibilitychange'));
    });
    console.log('hidden: suspended rAF, >256 KiB drained, ACK reached final offset');

    const attachBefore = frames.sent.filter(frame => frame.type === 'attach').length;
    await owner.evaluate(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data) {
        if (document.hidden && typeof data === 'string' && JSON.parse(data).type === 'pty-ack') return;
        return send.call(this, data);
      };
      Object.defineProperty(document, 'visibilityState', { get: () => 'hidden', configurable: true });
      Object.defineProperty(document, 'hidden', { get: () => true, configurable: true });
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await command('beardr-flood');
    await owner.getByText('출력 확인 지연으로 연결이 끊겼습니다. (4008)').waitFor({ timeout: 12000 });
    assert.equal(frames.sent.filter(frame => frame.type === 'attach').length, attachBefore);
    await owner.evaluate(() => {
      Reflect.deleteProperty(document, 'hidden');
      Reflect.deleteProperty(document, 'visibilityState');
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await ready(owner);
    assert.equal(frames.sent.filter(frame => frame.type === 'attach').length, attachBefore + 1);
    await owner.clock.resume();
    console.log('hidden 4008: losing ACKs disconnects; returning to visible automatically attaches exactly once');

    await mobile.getByRole('button', { name: '다시 가져오기' }).click();
    await ready(mobile);
    assert.equal((await mobileBanner.boundingBox())?.height, 0, 'Connected banner must take no screen space');
    await mobile.screenshot({ path: `${reconnectEvidence}connected-390x844.png` });
    const beforeRestart = deviceFrames.sent.length;
    const restartSockets = deviceFrames.sockets;
    const ownerSockets = frames.sockets;
    const reconnecting = (attempt: number) => mobileBanner.and(mobile.locator(`[data-attempt="${attempt}"]`))
      .getByText('다시 연결하는 중…', { exact: true });
    await killGateway();
    await reconnecting(1).waitFor();
    await mobileBanner.getByRole('button', { name: '다시 연결', exact: true }).waitFor();
    assert.equal(await mobile.locator('#key-notice').isHidden(), true);
    await mobile.screenshot({ path: `${reconnectEvidence}reconnecting-390x844.png` });
    await reconnecting(6).waitFor({ timeout: 30000 });
    assert.ok(deviceFrames.sockets >= restartSockets + 5, 'Must keep trying while the gateway is down');
    assert.equal(frames.sockets, ownerSockets, 'Takeover must not retry even through a gateway outage');
    await mobile.screenshot({ path: `${reconnectEvidence}still-retrying-390x844.png` });
    await startGateway();
    // The online event bypasses the next backoff without using the manual button.
    await mobile.evaluate(() => window.dispatchEvent(new Event('online')));
    await ready(mobile);
    assert.deepEqual(deviceFrames.sent.slice(beforeRestart).filter(frame => ['input', 'send-keys', 'take-over'].includes(frame.type)), []);
    assert.equal(deviceFrames.sent.slice(beforeRestart).filter(frame => frame.type === 'attach').length, 1);
    assert.equal((await mobileBanner.boundingBox())?.height, 0);
    console.log('reconnect: SIGKILL, 5 failed retries, online bypasses backoff after restart; takeover stays stopped and no input replays');

    const beforeStop = deviceFrames.sent.length;
    await stopGateway();
    await reconnecting(1).waitFor();
    await startGateway();
    await ready(mobile);
    assert.equal(deviceFrames.sent.slice(beforeStop).filter(frame => frame.type === 'attach').length, 1);
    assert.equal(frames.sockets, ownerSockets);
    console.log('reconnect: CLI stop/start recovers without an online event or button; retry count reset');

    let shared = false;
    let lists = 0;
    const calls: string[] = [];
    await owner.route('**/api/machines**', async route => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      calls.push(`${request.method()} ${path}`);
      if (path === '/api/machines' || path === '/api/machines/refresh') {
        const readiness = { status: lists++ === 0 ? 'pending' : 'ready' };
        return route.fulfill({ json: { canManage: true, machines: [
          { id: '1'.repeat(32), label: 'Remote fixture', enabled: true, shared, legacy: false, saved: shared, readiness, needsApproval: !shared, destinationChanged: !shared, destination: { target: 'fixture', session: 'test' } },
          { id: '2'.repeat(32), label: 'Env fixture', enabled: true, shared: false, legacy: true, saved: false, readiness: { status: 'unchecked' }, needsApproval: true, destinationChanged: true, destination: { target: 'env-fixture', session: 'test' } },
        ] } });
      }
      if (request.method() === 'POST' && path.endsWith('/check')) {
        return route.fulfill({ status: 409, json: { error: { code: 'machine_auth_required', help: 'fixture' } } });
      }
      shared = request.method() === 'POST';
      return route.fulfill({ status: 204 });
    });
    await openSettings(owner);
    const machines = owner.locator('#machine-settings');
    await machines.getByText('Remote fixture').waitFor();
    await machines.getByText('준비 조건을 점검하고 있습니다.').waitFor();
    await machines.getByText('준비 조건을 모두 충족합니다.').waitFor();
    const envMachine = machines.getByRole('listitem').filter({ hasText: 'Env fixture' });
    assert.match(await envMachine.innerText(), /호스트 설정에서 허용.*ID를 빼면 이 허용이 끝납니다/);
    const shareDialog = owner.getByRole('alertdialog', { name: '원격 머신 공유' });
    await envMachine.getByRole('button', { name: '다시 공유' }).click();
    assert.match(await shareDialog.innerText(), /재시작할 때까지만 적용되며 상태 파일은 바뀌지 않습니다/);
    await owner.keyboard.press('Escape');
    const savedMachine = machines.getByRole('listitem').filter({ hasText: 'Remote fixture' });
    await savedMachine.getByRole('button', { name: '준비 조건 점검' }).click();
    await savedMachine.getByText(/machine_auth_required/).waitFor();
    await savedMachine.getByRole('button', { name: '다시 공유' }).click();
    assert.match(await shareDialog.innerText(), /모든 기기가 이 머신의 셸에 접근/);
    assert.match(await shareDialog.innerText(), /SSH 대상 또는 이름 있는 세션이 바뀌었습니다/);
    await shareDialog.getByRole('button', { name: '공유 켜기' }).click();
    await savedMachine.getByText('공유 중 · 상태 파일에 저장').waitFor();
    assert.ok(calls.includes('POST /api/machines/refresh'));
    assert.ok(calls.includes('POST /api/machines/' + '1'.repeat(32) + '/share'));
    await owner.screenshot({ path: `${evidence}machines-settings-1060x720.png` });
    await owner.unroute('**/api/machines**');
    await closeSettings(owner);
    await openSettings(owner);
    await owner.getByText(/페어링 없이 셸에 접근/).waitFor();
    assert.ok(await owner.locator('#manage-devices').isHidden());
    const adminLabel = 'Test administrator';
    const pairStatus = await owner.evaluate(async ({ code, label }) => (await fetch('/api/devices/pair', {
      method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ code, label }),
    })).status, { code: await issueCode('owner'), label: adminLabel });
    assert.equal(pairStatus, 204);
    const pairedDevices = JSON.parse(gatewayCli('devices', 'list')) as { id: string; label: string }[];
    const administrator = pairedDevices.find(device => device.label === adminLabel);
    assert.ok(administrator);
    gatewayCli('devices', 'promote', administrator.id);
    await closeSettings(owner);
    await openSettings(owner);
    await owner.getByRole('button', { name: '페어링된 기기' }).click();
    const devices = owner.getByRole('dialog', { name: '페어링된 기기' });
    const mobileDevice = pairedDevices.find(device => device.id !== administrator.id);
    assert.ok(mobileDevice);
    const revokeMobile = devices.getByRole('button', { name: `${mobileDevice.label} 기기 해지`, exact: true });
    await revokeMobile.waitFor();
    await owner.screenshot({ path: `${evidence}devices-1060x720.png` });
    await revokeMobile.click();
    await owner.getByRole('alertdialog').getByRole('button', { name: '기기 해지', exact: true }).click();
    await devices.getByText('기기를 해지했습니다.', { exact: true }).waitFor();
    await mobile.getByRole('heading', { name: '기기 페어링' }).waitFor();
    assert.deepEqual(errors, []);
    console.log('revocation: paired administrator dialog revokes the live mobile client and returns it to pairing');
  } finally { await browser.close(); }
});
await withGateway(join(evidence, 'owner-auth-off'), async ({ origin, issueCode, gatewayCli }) => {
  assert.match(gatewayCli('owner-auth', 'status'), /disabled/);
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
    args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
  try {
    const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1060, height: 720 } });
    await page.addInitScript(() => { Reflect.deleteProperty(AbortSignal, 'any'); });
    await page.goto(`https://owner.${origin}/`);
    await page.getByRole('heading', { name: '기기 페어링' }).waitFor();
    await page.locator('#pair-code').fill(await issueCode('owner'));
    await page.getByRole('button', { name: '기기 연결', exact: true }).click();
    await ready(page);
    await openSettings(page);
    await page.getByText('Tailscale 소유자 자동 인증: 꺼짐.', { exact: false }).waitFor();
    assert.ok(await page.locator('#manage-devices').isHidden());
    const [device] = JSON.parse(gatewayCli('devices', 'list')) as { id: string }[];
    assert.ok(device);
    gatewayCli('devices', 'promote', device.id);
    await closeSettings(page);
    await openSettings(page);
    await page.getByRole('button', { name: '페어링된 기기' }).click();
    await page.getByRole('dialog', { name: '페어링된 기기' }).getByRole('button', { name: /기기 해지/ }).waitFor();
    gatewayCli('devices', 'revoke', device.id);
    await page.getByRole('heading', { name: '기기 페어링' }).waitFor();
  } finally { await browser.close(); }
}, undefined, undefined, false);

const shellLinks = [
  { label: 'see', prefix: 'see ', url: `https://wrap.test/${'x'.repeat(90)}/complete` },
  { label: 'remote:', prefix: 'remote:      ', url: `https://remote.test/${'y'.repeat(75)}/complete` },
];
await withGateway(join(evidence, 'wrapped-url'), async ({ origin, herdr, root }) => {
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
    args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
  try {
    const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
    await page.addInitScript(() => {
      window.openedTerminalLinks = [];
      window.open = (...args) => { window.openedTerminalLinks.push(args); return null; };
    });
    const frames = observe(page);
    await page.goto(`https://owner.${origin}/`);
    await ready(page);
    await until(() => frames.output().includes('BEARDR_READY$'), 'Disposable shell prompt missing');
    const first = frames.received.length;
    const inputAt = frames.sent.length;
    const input = page.locator('#terminal textarea');
    await input.focus();
    await page.keyboard.insertText('beardr-wrap-url');
    await until(() => frames.sent.slice(inputAt).some(frame => frame.type === 'input' && frame.data === 'beardr-wrap-url'),
      'Wrapped URL fixture command was not sent');
    await page.locator('#keybar').getByRole('button', { name: 'Enter', exact: true }).click();
    await until(() => frames.sent.slice(inputAt).some(frame => frame.type === 'send-keys' && frame.keys?.[0] === 'enter'),
      'Wrapped URL fixture key-bar Enter was not sent');
    await until(() => frames.output(first).split('details.').length === 3, 'Wrapped URL fixture did not send both final words');
    // herdr places each continuation at an explicit cursor coordinate (not a VT wrap).
    const output = frames.output(first);
    const chunks = output.split('\x1b[');
    await page.evaluate(() => {
      (document.activeElement as HTMLElement | null)?.blur();
      return new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    });
    const cols = Number((await page.locator('#dimensions').textContent())?.split('×')[0]);
    const tapCell = async (x: number, y: number) => {
      const point = await page.locator('#terminal canvas').evaluate((canvas, [x, y]) => {
        const [cols, rows] = document.getElementById('dimensions')!.textContent!.split('×').map(Number);
        const box = canvas.getBoundingClientRect();
        return { x: box.left + (x - 0.5) * box.width / cols, y: box.top + (y - 0.5) * box.height / rows };
      }, [x, y]);
      await page.touchscreen.tap(point.x, point.y);
    };
    const expected: string[][] = [];
    for (const { label, prefix, url } of shellLinks) {
      const row = Number(chunks.map((chunk, index) => {
        const at = /^(\d+);1H/.exec(chunk);
        if (!at) return;
        const text = chunk.slice(at[0].length) || chunks[index + 1]?.replace(/^[\d;]+m/, '');
        return text?.startsWith(label) ? at[1] : undefined;
      }).find(Boolean));
      assert.ok(row > 0 && output.includes(`\x1b[${row + 1};1H`), `herdr must redraw the URL after ${label}`);
      const finalRow = row + Math.floor((prefix.length + url.length - 1) / cols);
      const finalLength = (prefix.length + url.length - 1) % cols + 1;
      assert.ok(finalRow > row + 1 && finalLength + 2 <= cols);
      for (let y = row; y <= finalRow; y++) {
        await tapCell(y === row ? prefix.length + 3 : 3, y);
        expected.push([url, '_blank', 'noopener,noreferrer']);
        assert.deepEqual(await page.evaluate(() => window.openedTerminalLinks), expected);
      }
      assert.equal(await input.evaluate(el => document.activeElement === el), false);
      await tapCell(finalLength + 2, finalRow);
      assert.deepEqual(await page.evaluate(() => window.openedTerminalLinks), expected);
      assert.equal(await input.evaluate(el => document.activeElement === el), false);
    }
    console.log('links: key-bar Enter ran both prefixed shell URLs; all redrawn rows open, but trailing prose does not');

    const [{ paneId }] = await page.evaluate(async () => (await fetch('/api/panes')).json());
    herdr('pane', 'report-agent', paneId, '--source', 'cursor-fixture', '--agent', 'pi', '--state', 'idle');
    await page.reload();
    await ready(page);
    assert.equal(await page.locator('#profile').textContent(), 'pi');
    const markerAt = frames.received.length;
    herdr('pane', 'run', paneId, 'beardr-cursor-editor');
    for (const [marker, x, y] of [['MAIN_EDITOR', 8, 5], ['ALT_EDITOR', 13, 8]] as const) {
      await until(() => {
        const text = frames.output(markerAt);
        return text.indexOf(`\x1b[${y};${x}H\x1b[?25l`, text.indexOf(marker)) >= 0 && text.includes(marker);
      }, `herdr attach did not forward the hidden ${marker} caret`);
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
      await input.blur();
      for (const row of [2, y - 1, y + 2]) {
        await tapCell(20, row);
        assert.equal(await input.evaluate(el => document.activeElement === el), false, `${marker}: output and borders are not the editor`);
      }
      for (const row of [y, y + 1]) {
        await tapCell(20, row);
        assert.equal(await input.evaluate(el => document.activeElement === el), true, `${marker}: the whole enclosed row is input`);
        await input.blur();
      }
      if (marker === 'MAIN_EDITOR') await writeFile(join(root, 'cursor-editor-alt'), '');
    }
    console.log('pi editor: isolated herdr attach preserved the hidden caret and both editor rows on the main and alternate screens');

    const build = await page.locator('meta[name="beardr-build"]').getAttribute('content');
    assert.match(build ?? '', /^[0-9a-f]{64}$/);
    assert.equal(await page.evaluate(async () => (await (await fetch('/api/build')).json()).id), build);
    const banner = page.locator('#connection-banner');
    const status = banner.getByRole('status');
    const newBuild = status.getByText('새 버전이 있습니다', { exact: true });
    const reload = banner.getByRole('button', { name: '새로 고침', exact: true });
    assert.equal(await newBuild.isVisible(), false);
    assert.equal(await status.count(), 1, 'The existing connection row has one live region');
    await status.evaluate(node => {
      node.dataset.updates = '0';
      new MutationObserver(records => { node.dataset.updates = String(Number(node.dataset.updates) + records.length); })
        .observe(node.querySelector('#update-status')!, { childList: true, subtree: true, characterData: true });
    });
    await page.route('**/api/build', route => route.fulfill({ json: { id: 'f'.repeat(64) } }));
    const before = frames.sockets;
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await newBuild.waitFor();
    const row = await banner.boundingBox();
    const stage = await page.locator('.terminal-stage').boundingBox();
    assert.ok(row && stage && stage.y >= row.y + row.height - 0.5, 'The update row must not cover the terminal');
    await Promise.all([page.waitForResponse('**/api/build'), page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))]);
    await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    assert.equal(await status.getAttribute('data-updates'), '1', 'The same build is announced once');
    assert.equal(frames.sockets, before, 'An available update must not automatically reload the tab');
    await Promise.all([page.waitForEvent('framenavigated'), reload.click()]);
    console.log('build: deployed version mismatch appears in the connection row; only the button reloads the page');
  } finally { await browser.close(); }
}, async ({ root }) => {
  const lines = shellLinks.map(({ prefix, url }) => `'${prefix}${url} for details.'`).join(' ');
  await writeFile(join(root, 'beardr-wrap-url'), `#!/bin/sh\nprintf '%s\\n' ${lines}\n`, { mode: 0o700 });
  await writeFile(join(root, 'beardr-cursor-editor'), `#!/usr/bin/env python3
import os, time
from pathlib import Path
flag = Path(os.environ['HOME']) / 'cursor-editor-alt'
border = '─' * os.get_terminal_size().columns
write = lambda text: os.write(1, text.encode())
write('\\x1b[2J\\x1b[2;1Hpi output\\x1b[4;1H' + border + '\\x1b[5;1HMAIN_EDITOR\\x1b[6;1Hsecond row\\x1b[7;1H' + border + '\\x1b[2A\\x1b[8G\\x1b[?25l')
while not flag.exists(): time.sleep(0.05)
write('\\x1b[?1049h\\x1b[2J\\x1b[2;1Hpi output\\x1b[7;1H' + border + '\\x1b[8;1HALT_EDITOR\\x1b[9;1Hsecond row\\x1b[10;1H' + border + '\\x1b[8;13H\\x1b[?25l')
time.sleep(15)
`, { mode: 0o700 });
});
await testGatewayVisibility();
await testGatewayGraphics();
