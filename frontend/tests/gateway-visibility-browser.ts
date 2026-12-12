import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import type { PaneInfo } from '../src/transport.ts';
import { withGateway } from './gateway-fixture.ts';

async function until<T>(check: () => Promise<T | undefined>, message: string, timeout = 8500): Promise<T> {
  const end = Date.now() + timeout;
  do {
    const result = await check();
    if (result !== undefined) return result;
    await pause(25);
  } while (Date.now() < end);
  assert.fail(message);
}

export async function startShellClient(root: string, session: string, start: (label: string, command: string, args: string[]) => unknown) {
  const script = join(root, `client-${session}.py`);
  // Start an actual shell client at a known size without joining the user's TUI.
  await writeFile(script, `import fcntl, os, pty, signal, struct, sys, termios
child, fd = pty.fork()
if child == 0:
    fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 100, 0, 0))
    os.environ['TERM'] = 'xterm-256color'
    os.execlp('herdr', 'herdr', '--session', sys.argv[1])
def stop(*args):
    os.close(fd)
signal.signal(signal.SIGTERM, stop)
try:
    while os.read(fd, 65536): pass
except OSError:
    pass
finally:
    os.waitpid(child, 0)
`);
  start(`shell-client-${session}`, 'python3', [script, session]);
}

export async function paneSizeProbe(path: string, run: (command: string) => unknown) {
  await writeFile(`${path}.py`, `import os, sys, time
path = sys.argv[1]
while True:
    size = os.get_terminal_size()
    with open(path + '.tmp', 'w') as f: f.write(f'{size.columns}×{size.lines}')
    os.replace(path + '.tmp', path)
    time.sleep(.05)
`);
  run(`python3 '${path}.py' '${path}'`);
  const read = () => readFile(path, 'utf8').catch(() => undefined);
  const initial = await until(async () => {
    const size = await read();
    return size?.endsWith('×31') ? size : undefined;
  }, 'Isolated pane did not match the native shell client size').catch(async error => {
    throw new Error(`${error.message} (current size: ${await read()})`, { cause: error });
  });
  return { initial, read };
}

export function show(page: Page, hidden: boolean, pageTransition = false) {
  // Headless Chromium does not reliably hide real tabs. The sockets and 5s timer are real.
  return page.evaluate(({ hidden, pageTransition }) => {
    if (pageTransition) {
      window.dispatchEvent(new PageTransitionEvent(hidden ? 'pagehide' : 'pageshow', { persisted: true }));
      return;
    }
    if (hidden) Object.defineProperty(document, 'hidden', { get: () => true, configurable: true });
    else Reflect.deleteProperty(document, 'hidden');
    document.dispatchEvent(new Event('visibilitychange'));
  }, { hidden, pageTransition });
}

export function trackConnections(page: Page) {
  const terminal = { opened: 0, closed: 0 };
  const graphics = { opened: 0, closed: 0 };
  const sent: { type: string; terminalId?: string; data?: string }[] = [];
  page.on('websocket', ws => {
    const path = new URL(ws.url()).pathname;
    const counter = path === '/api/ws' ? terminal : path === '/api/graphics' ? graphics : undefined;
    if (!counter) return;
    counter.opened++;
    ws.on('close', () => counter.closed++);
    if (path === '/api/ws') ws.on('framesent', event => sent.push(JSON.parse(event.payload.toString())));
  });
  return { terminal, graphics, sent };
}

type Subscriber = { socket: WebSocket; role: 'observer' | 'writer' };

export async function visibilityLifecycle(page: Page, pane: PaneInfo, probe: Awaited<ReturnType<typeof paneSizeProbe>>,
  sockets: ReturnType<typeof trackConnections>, { compose = false } = {}) {
  const ready = page.locator('#connection-indicator[data-ready="true"]');
  const status = page.locator('#connection-status');
  const dimensions = page.locator('#dimensions');
  const graphicsStatus = page.locator('#inline-images-status');
  const matchSize = (expected: string, timeout: number) => until(async () => {
    const size = await probe.read();
    return size === expected ? size : undefined;
  }, `Wanted ${expected}; isolated pane never restored that size`, timeout).catch(async error => {
    throw new Error(`${error.message} (current size: ${await probe.read()})`, { cause: error });
  });
  const waitForGraphics = () => until(async () => (await graphicsStatus.textContent()) === '' ? true : undefined,
    'Graphics never received a usable scene');
  await ready.waitFor();
  await waitForGraphics();
  const mobileSize = (await dimensions.textContent())!;
  assert.notEqual(mobileSize, probe.initial);
  await matchSize(mobileSize, 2500);
  const counts = () => ({ terminal: { ...sockets.terminal }, graphics: { ...sockets.graphics } });
  const start = counts();
  await status.evaluate(node => {
    new MutationObserver(records => {
      if (records.some(record => [...record.addedNodes].some(added => added.textContent === '다시 연결하는 중…'))) {
        node.dataset.reconnectingSeen = 'true';
      }
    }).observe(node, { childList: true });
  });
  await show(page, true);
  await pause(250);
  await show(page, false);
  await pause(4950);
  assert.deepEqual(counts(), start, 'Returning within five seconds must preserve both sockets');
  assert.equal(await probe.read(), mobileSize);

  if (compose) await page.locator('#terminal textarea').evaluate(input => {
    input.focus();
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    (input as HTMLTextAreaElement).value = '한';
    input.dispatchEvent(new CompositionEvent('compositionupdate', { data: '한', bubbles: true }));
  });
  const startAt = Date.now();
  await show(page, true);
  if (compose) await until(async () => sockets.sent.some(frame => frame.type === 'input' && frame.data === '한') ? true : undefined,
    'Hiding the same pane discarded the IME composition', 2500);
  await until(async () => sockets.terminal.closed === start.terminal.closed + 1 &&
    sockets.graphics.closed === start.graphics.closed + 1 ? true : undefined, 'Hidden tab did not close both sockets', 7500);
  assert.ok(Date.now() - startAt >= 4900, 'Sockets closed before the five-second grace period');
  await matchSize(probe.initial, 2000);
  assert.equal(sockets.terminal.opened, start.terminal.opened, 'Hidden tab tried to attach again');
  assert.equal(await status.textContent(), '연결됨', 'An intentional close was shown as connection loss');
  await show(page, false);
  await ready.waitFor();
  await waitForGraphics();
  await matchSize(mobileSize, 2000);
  assert.equal(sockets.terminal.opened, start.terminal.opened + 1);
  assert.equal(sockets.graphics.opened, start.graphics.opened + 1);
  assert.equal(sockets.sent.findLast(frame => frame.type === 'attach')?.terminalId, pane.terminalId);
  assert.equal(await page.locator('#key-notice').isVisible(), false);
  assert.equal(await page.locator('#connection-action').isVisible(), false);

  // pagehide may follow visibilitychange, but it must not inherit its timer.
  const beforePagehide = counts();
  await show(page, true);
  await show(page, true, true);
  await until(async () => sockets.terminal.closed === beforePagehide.terminal.closed + 1 &&
    sockets.graphics.closed === beforePagehide.graphics.closed + 1 ? true : undefined,
  'pagehide did not release both sockets immediately', 2000);
  await matchSize(probe.initial, 2000);
  assert.equal(await status.textContent(), '연결됨');
  // Restore document visibility, but let pageshow itself initiate the attach.
  await page.evaluate(() => Reflect.deleteProperty(document, 'hidden'));
  await show(page, false, true);
  await ready.waitFor();
  await waitForGraphics();
  await matchSize(mobileSize, 2000);
  assert.equal(sockets.terminal.opened, beforePagehide.terminal.opened + 1);
  assert.equal(sockets.graphics.opened, beforePagehide.graphics.opened + 1);
  assert.equal(sockets.sent.findLast(frame => frame.type === 'attach')?.terminalId, pane.terminalId);
  assert.equal(await status.getAttribute('data-reconnecting-seen'), null, 'Intentional resume must not flash a reconnect message');

  const subscribe = () => page.evaluate(({ hostId, terminalId }) => new Promise<Subscriber['role']>((resolve, reject) => {
    const socket = new WebSocket(new URL('/api/ws', location.href.replace(/^http/, 'ws')));
    const timeout = setTimeout(() => { socket.close(); reject(new Error('Observer did not attach')); }, 4000);
    const win = window as Window & { testSubscriber?: Subscriber };
    socket.onopen = () => socket.send(JSON.stringify({ type: 'attach', hostId, terminalId, cols: 80, rows: 24 }));
    socket.onmessage = ({ data }) => {
      const frame = JSON.parse(data);
      if (frame.type !== 'snapshot' && frame.type !== 'pty-data') return;
      socket.send(JSON.stringify({ type: 'pty-ack', offset: frame.offset }));
      if (frame.type === 'snapshot') {
        clearTimeout(timeout);
        win.testSubscriber = { socket, role: frame.role };
        resolve(frame.role);
      }
    };
  }), { hostId: pane.host.id, terminalId: pane.terminalId });
  assert.equal(await subscribe(), 'observer');
  const withObserver = counts();
  await show(page, true);
  await until(async () => sockets.terminal.closed === withObserver.terminal.closed + 1 &&
    sockets.graphics.closed === withObserver.graphics.closed + 1 ? true : undefined, 'Hidden writer did not leave the observer', 7500);
  await pause(250);
  assert.equal(await probe.read(), mobileSize, 'A remaining observer did not keep herdr attach alive');
  await page.evaluate(() => {
    const socket = (window as Window & { testSubscriber?: Subscriber }).testSubscriber?.socket;
    if (socket?.readyState !== WebSocket.OPEN) throw new Error('Observer disconnected with the writer');
    socket.close(); // No detach frame: the gateway cannot infer an intentional departure.
  });
  await until(async () => sockets.terminal.closed === withObserver.terminal.closed + 2 ? true : undefined,
    'The observer socket did not close', 2000);
  await pause(500);
  assert.equal(await probe.read(), mobileSize, 'An unexpected last disconnect must keep the attach in its grace period');
  assert.equal(await subscribe(), 'writer');
  await page.evaluate(() => {
    const socket = (window as Window & { testSubscriber?: Subscriber }).testSubscriber!.socket;
    socket.send(JSON.stringify({ type: 'detach' }));
    socket.close();
  });
  await matchSize(probe.initial, 2000);
  await show(page, false);
  await ready.waitFor();
  assert.equal(await status.textContent(), '연결됨');
  console.log(`visibility ${pane.host.id === 'local' ? 'local' : 'SSH'}: retained both sockets before 5s; released ${mobileSize} back to ${probe.initial}, resumed the same pane; observer and unannounced close preserved the attach until an explicit detach`);
}

export async function testGatewayVisibility() {
  const evidence = fileURLToPath(new URL('../../spike/output/visibility/', import.meta.url));
  await withGateway(evidence, async ({ origin, root, herdr }) => {
    const id = JSON.parse(herdr('api', 'snapshot')).result.snapshot.focused_pane_id as string;
    const probe = await paneSizeProbe(join(root, 'local-size'), command => herdr('pane', 'run', id, command));
    const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
      args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
        ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
    try {
      const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
      page.setDefaultTimeout(8000);
      const sockets = trackConnections(page);
      const panes = page.waitForResponse('**/api/catalog');
      await page.goto(`https://owner.${origin}/`);
      const [pane] = (await (await panes).json()).panes as PaneInfo[];
      assert.equal(pane.paneId, id);
      // The probe is itself a shell command. Keep it alive while checking composition delivery.
      await visibilityLifecycle(page, pane, probe, sockets, { compose: true });
    } finally { await browser.close(); }
  }, ({ root, start }) => startShellClient(root, 'browser', start));
}
