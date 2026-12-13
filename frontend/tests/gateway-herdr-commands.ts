import assert from 'node:assert/strict';
import { appendFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { withGateway } from './gateway-fixture.ts';
import { openSettings, closeSettings } from './sidebar-browser.ts';

const evidence = fileURLToPath(new URL('../../spike/output/herdr-commands/', import.meta.url));
const commandPath = '/api/herdr/command';
type Fixture = Parameters<Parameters<typeof withGateway>[1]>[0];
type Pane = { workspace_id: string; tab_id: string; pane_id: string; terminal_id: string; cwd: string };
type Target = { workspaceId: string; tabId: string; paneId: string; terminalId: string };
type Command = { command: 'new-tab' } | { command: 'split'; direction: 'right' | 'down' } |
  { command: 'pane-neighbor'; direction: 'left' | 'right' | 'up' | 'down' } | { command: 'tab-step'; delta: -1 | 1 };
const target = (p: Pane): Target => ({ workspaceId: p.workspace_id, tabId: p.tab_id, paneId: p.pane_id, terminalId: p.terminal_id });
const request = ({ workspaceId, paneId, terminalId }: Target, command: Command) =>
  ({ hostId: 'local', workspaceId, paneId, terminalId, ...command });
const snapshot = (fixture: Fixture): { focused_pane_id: string; panes: Pane[] } =>
  JSON.parse(fixture.herdr('api', 'snapshot')).result.snapshot;

async function until(condition: () => unknown, message: string) {
  const end = Date.now() + 12_000;
  do { if (await condition()) return; await pause(40); } while (Date.now() < end);
  assert.fail(message);
}

async function checkTargeting(page: Page, fixture: Fixture) {
  const { herdr, rpc, root, origin } = fixture;
  // Use the real owner origin, but no app: attaching a pane can itself focus a tab.
  const url = `https://owner.${origin}/command-test`;
  await page.route(url, route => route.fulfill({ contentType: 'text/html', body: '<!doctype html>' }));
  await page.goto(url);
  async function post(body: object, status = 200) {
    // Pace owner identity lookups. Never retry a mutation.
    await pause(160);
    const result = await page.evaluate(async ({ url, body }) => {
      const response = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
      return { status: response.status, body: await response.json() };
    }, { url: commandPath, body });
    assert.equal(result.status, status, JSON.stringify(result.body));
    return result.body as { pane: Target | null; reason?: string };
  }
  async function command(from: Target, action: Command) {
    const { pane } = await post(request(from, action));
    assert.ok(pane);
    const actual = snapshot(fixture).panes.find(item => item.pane_id === pane.paneId);
    assert.ok(actual);
    assert.deepEqual(pane, target(actual));
    return pane;
  }
  const first = target(snapshot(fixture).panes[0]);
  const cwd = join(root, '다른 작업');
  await mkdir(cwd);
  // The base fixture reports HOME via OSC 7. Make split shells report their real PWD instead.
  await appendFile(join(root, 'config/herdr/bashrc'), `printf '\\033]7;file://localhost%s\\a' "$PWD"\n`);
  const split = (id: string, direction: string) => {
    const ids = new Set(snapshot(fixture).panes.map(p => p.pane_id));
    herdr('pane', 'split', '--pane', id, '--direction', direction, '--cwd', cwd, '--no-focus');
    return target(snapshot(fixture).panes.find(p => !ids.has(p.pane_id))!);
  };
  const second = split(first.paneId, 'right');
  const third = split(second.paneId, 'down');
  const layout = async () => {
    const { layout } = await rpc('pane.layout', { pane_id: first.paneId }) as {
      layout: { panes: { pane_id: string; rect: object }[] };
    };
    return new Map(layout.panes.map(p => [p.pane_id, p.rect]));
  };
  const before = await layout();
  assert.equal(snapshot(fixture).focused_pane_id, first.paneId);
  assert.equal(snapshot(fixture).panes.find(p => p.pane_id === third.paneId)?.cwd, cwd);
  const right = { command: 'split', direction: 'right' } as const;
  await post({ ...request(third, right), terminalId: first.terminalId }, 409);
  assert.deepEqual(await layout(), before);
  const added = await command(third, right);
  const after = await layout();
  assert.equal(after.size, before.size + 1);
  // pane.split silently ignores pane_id; only target_pane_id splits the requested pane.
  for (const { paneId } of [first, second]) assert.deepEqual(after.get(paneId), before.get(paneId));
  assert.notDeepEqual(after.get(third.paneId), before.get(third.paneId));
  assert.equal(snapshot(fixture).panes.find(p => p.pane_id === added.paneId)?.cwd, cwd);
  assert.deepEqual(await command(third, { command: 'pane-neighbor', direction: 'right' }), added);
  assert.deepEqual(await command(added, { command: 'pane-neighbor', direction: 'left' }), third);
  assert.deepEqual(await post(request(third, { command: 'pane-neighbor', direction: 'down' })), { pane: null, reason: 'no_neighbor' });
  assert.equal(snapshot(fixture).focused_pane_id, first.paneId);

  herdr('workspace', 'create', '--cwd', cwd, '--label', 'Other', '--no-focus');
  const other = target(snapshot(fixture).panes.find(p => p.workspace_id !== first.workspaceId)!);
  const tabs = async () => {
    const list = await rpc('tab.list', { workspace_id: other.workspaceId }) as { tabs: { tab_id: string }[] };
    return list.tabs.map(t => t.tab_id);
  };
  const middle = await command(other, { command: 'new-tab' });
  const last = await command(other, { command: 'new-tab' });
  assert.deepEqual(await tabs(), [other.tabId, middle.tabId, last.tabId]);
  assert.equal(snapshot(fixture).focused_pane_id, first.paneId);
  const active = await command(middle, { command: 'split', direction: 'down' });
  await rpc('tab.focus', { tab_id: middle.tabId });
  await rpc('pane.focus_direction', { pane_id: middle.paneId, direction: 'down' });
  assert.equal(snapshot(fixture).focused_pane_id, active.paneId);
  await rpc('tab.focus', { tab_id: first.tabId });
  // Reordering must change adjacency, not just rotate the same three-tab cycle.
  await rpc('tab.move', { tab_id: middle.tabId, insert_index: 0 });
  assert.deepEqual(await tabs(), [middle.tabId, other.tabId, last.tabId]);
  assert.equal(snapshot(fixture).focused_pane_id, first.paneId);
  const step = (from: Target, delta: -1 | 1) => command(from, { command: 'tab-step', delta });
  assert.deepEqual(await step(last, 1), active);
  assert.deepEqual(await step(active, -1), last);
  assert.deepEqual(await step(other, -1), active);
  assert.deepEqual(await step(other, 1), last);
  assert.equal(snapshot(fixture).focused_pane_id, first.paneId);
  console.log('herdr API: nonfocused split, cwd, neighbors, workspace, reordered tabs, wrap and last active pane');
}

const hostKeys = `
[keys]
prefix = "ctrl+p"
new_tab = ["prefix+shift+t", "prefix+ㅆ"]
rename_tab = ""
split_vertical = ["prefix+v", "prefix+ㅍ"]
split_horizontal = ["prefix+s", "prefix+ㄴ"]
settings = ""
focus_pane_left = "prefix+left"
focus_pane_down = "prefix+down"
focus_pane_up = "prefix+up"
focus_pane_right = "prefix+right"
previous_tab = "prefix+h"
next_tab = ["prefix+l", "ctrl+shift+l"]
goto = "prefix+ctrl+g"
`;

async function captureInput(fixture: Fixture, first: Target) {
  const file = join(fixture.root, 'captured');
  await writeFile(join(fixture.root, 'capture-input'), `#!/usr/bin/env python3
import os, tty
tty.setraw(0)
with open(os.path.join(os.environ['HOME'], 'captured'), 'wb', buffering=0) as out:
    while data := os.read(0, 4096):
        out.write(data)
`, { mode: 0o700 });
  fixture.herdr('pane', 'run', first.paneId, 'capture-input');
  await until(() => readFile(file).catch(() => false), 'Input recorder did not start');
  return async (expected: string) => {
    const bytes = Buffer.from(expected);
    await until(async () => (await readFile(file)).length >= bytes.length, 'Pane input was not delivered');
    assert.deepEqual(await readFile(file), bytes);
  };
}

async function checkBrowser(page: Page, fixture: Fixture, custom: boolean) {
  const first = target(snapshot(fixture).panes[0]);
  const recorded = await captureInput(fixture, first);
  // The pi profile exercises a Ctrl+P collision without starting a model or submitting a prompt.
  if (custom) fixture.herdr('pane', 'report-agent', first.paneId, '--source', 'commands-fixture', '--agent', 'pi', '--state', 'idle');
  const attached: string[] = [];
  const inputs: { type: string; data?: string; keys?: string[] }[] = [];
  const posts: object[] = [];
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('response', response => {
    if (response.status() === 429) errors.push(`429 ${new URL(response.url()).pathname}`);
  });
  let keyReads = 0;
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (path === commandPath) posts.push(req.postDataJSON());
    if (path === '/api/herdr/keys') keyReads++;
  });
  page.on('websocket', ws => {
    if (new URL(ws.url()).pathname !== '/api/ws') return;
    ws.on('framesent', event => {
      const frame = JSON.parse(event.payload.toString());
      if (frame.type === 'attach') attached.push(frame.terminalId);
      if (frame.type === 'input' || frame.type === 'send-keys') inputs.push(frame);
    });
  });
  const editor = page.locator('#terminal textarea');
  const ready = page.locator('#connection-indicator[data-ready="true"]');
  const drawer = page.locator('#pane-drawer');
  const menu = page.locator('#pane-menu');
  const plus = page.locator('#pane-tree .new-tab');
  const keybar = page.locator('#keybar button[aria-label="herdr"]');
  const guide = page.locator('#herdr-guide');
  const switchKeys = page.locator('#herdr-shortcuts');
  const prefix = custom ? 'Control+p' : 'Control+b';
  async function enter() {
    await editor.focus();
    await page.keyboard.press(prefix);
  }
  async function chord(key: string) {
    await enter();
    await page.keyboard.press(key);
  }
  const session = page.waitForResponse('**/api/session');
  const mapping = page.waitForResponse('**/api/herdr/keys?hostId=local').then(response => response.json(), () => null);
  await page.goto(`https://owner.${fixture.origin}/`);
  const currentSession = await (await session).json();
  const { capabilities } = currentSession;
  assert.ok(capabilities.includes('herdr-commands') && capabilities.includes('herdr-keys'));
  await ready.waitFor();
  assert.deepEqual(attached, [first.terminalId]);
  if (custom) {
    await chord('v');
    await recorded('\x10v');
    assert.deepEqual(posts, []);
  }
  await openSettings(page);
  assert.equal(await switchKeys.isChecked(), false);
  await switchKeys.check();
  const keys = await mapping;
  assert.ok(keys, 'Host key lookup failed');
  assert.deepEqual(keys.prefix, { mods: ['ctrl'], key: custom ? 'p' : 'b' });
  assert.deepEqual(keys.unsupported, []);
  if (custom) {
    assert.equal(keys.source, 'config');
    const conflict = page.locator('#herdr-conflict');
    await conflict.waitFor();
    assert.match(await conflict.innerText(), /pi/i);
  }
  await closeSettings(page);
  await ready.waitFor();
  const start = inputs.length;
  await enter();
  await guide.waitFor();
  await page.keyboard.press('Escape');
  await guide.waitFor({ state: 'hidden' });
  await chord('q');
  await page.getByText(/지원하지 않는 herdr|herdr.*지원하지 않/).first().waitFor();
  assert.equal(inputs.length, start);
  assert.deepEqual(posts, []);
  await chord(prefix);
  await recorded(custom ? '\x10v\x10' : '\x02');
  assert.deepEqual(inputs.slice(start).map(frame => [frame.type, frame.keys]), [['send-keys', [custom ? 'ctrl+p' : 'ctrl+b']]]);
  await page.keyboard.press('q');
  await recorded(custom ? '\x10v\x10q' : '\x02q');
  assert.deepEqual(attached, [first.terminalId]);
  await ready.waitFor();
  if (!custom) {
    // route.fetch uses Node DNS, outside Chromium's loopback resolver rules.
    const legacy = capabilities.filter((name: string) => !['herdr-commands', 'herdr-keys'].includes(name));
    await page.route('**/api/session', route => route.fulfill({ json: { ...currentSession, capabilities: legacy } }));
    // A pre-command gateway rejects an unknown POST before routing it to an API.
    await page.route(`**${commandPath}`, route => route.fulfill({ status: 405, body: '' }));
    await menu.tap();
    await drawer.waitFor();
    await plus.waitFor();
    await Promise.all([page.waitForResponse('**/api/session'), plus.tap()]);
    await plus.waitFor({ state: 'detached' });
    await keybar.waitFor({ state: 'detached' });
    await openSettings(page);
    assert.ok(!await switchKeys.isVisible());
    await closeSettings(page);
    await enter();
    await recorded('\x02q\x02');
    assert.ok(!await guide.isVisible());
    assert.deepEqual(posts, [request(first, { command: 'new-tab' })]);
    await pause(2000);
    await page.reload();
    await ready.waitFor();
    assert.ok(!await keybar.isVisible());
    await menu.tap();
    await drawer.waitFor();
    assert.ok(!await plus.isVisible());
    await openSettings(page);
    assert.ok(!await switchKeys.isVisible());
    assert.deepEqual(errors, []);
    console.log('herdr defaults: Ctrl+B twice delivers 02 once, q stays attached; legacy capability fallback');
    return;
  }

  await enter();
  await editor.evaluate(el => {
    const clipboardData = new DataTransfer();
    clipboardData.setData('text/plain', 'v한글');
    el.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
  });
  await until(() => inputs.some(input => input.data?.includes('v한글')), 'Clipboard text was intercepted');
  await page.keyboard.press('v');
  await until(() => inputs.at(-1)?.data === 'v', 'Paste did not cancel command mode');
  await enter();
  const composing = inputs.length;
  await editor.evaluate(el => {
    el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    el.dispatchEvent(new KeyboardEvent('keydown', { key: 'ㅍ', code: 'KeyV', isComposing: true, bubbles: true, cancelable: true }));
    el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '한' }));
  });
  await page.keyboard.press('v');
  await until(() => inputs.slice(composing).some(frame => frame.data?.endsWith('v')), 'IME did not cancel command mode');
  await chord('Control+g');
  await page.locator('#agent-picker[open]').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#agent-picker').waitFor({ state: 'hidden' });
  assert.deepEqual(posts, []);

  async function perform(from: Target, action: Command, run: () => Promise<unknown>) {
    // Allow identity lookup tokens for refresh, reattach and profile reads between gestures.
    await pause(1200);
    const count = posts.length;
    const streams = attached.length;
    const [response] = await Promise.all([page.waitForResponse(`**${commandPath}`), run()]);
    assert.equal(response.status(), 200, await response.text());
    const { pane } = await response.json() as { pane: Target };
    assert.ok(pane);
    await until(() => attached.slice(streams).includes(pane.terminalId), `No attach for ${pane.paneId}`);
    await ready.waitFor();
    await drawer.waitFor({ state: 'hidden' });
    assert.deepEqual(posts.slice(count), [request(from, action)]);
    assert.equal(attached.at(-1), pane.terminalId);
    assert.equal(await page.locator('#terminal textarea').count(), 1);
    assert.deepEqual(errors, []);
    return pane;
  }
  const right = await perform(first, { command: 'split', direction: 'right' }, async () => {
    await enter();
    await editor.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'ㅍ', code: 'KeyV', bubbles: true, cancelable: true,
    })));
  });
  assert.deepEqual(await perform(right, { command: 'pane-neighbor', direction: 'left' }, () => chord('ArrowLeft')), first);
  const tab = await perform(first, { command: 'new-tab' }, () => chord('Shift+t'));
  const previous = await perform(tab, { command: 'tab-step', delta: -1 }, () => chord('h'));
  assert.equal(previous.tabId, first.tabId);
  assert.deepEqual(await perform(previous, { command: 'tab-step', delta: 1 }, () => editor.press('Control+Shift+l')), tab);
  await openSettings(page);
  assert.equal(keyReads, 1, 'Same-host navigation should reuse the loaded shortcuts');
  const [reloaded] = await Promise.all([page.waitForResponse('**/api/herdr/keys?hostId=local'), page.locator('#herdr-reload').click()]);
  assert.ok(reloaded.ok());
  assert.equal(keyReads, 2);
  await switchKeys.uncheck();
  await closeSettings(page);
  await ready.waitFor();
  await keybar.tap();
  const chip = guide.locator('button[data-command="split-down"]');
  const bottom = await perform(tab, { command: 'split', direction: 'down' }, () => chip.tap());
  await menu.tap();
  const row = page.locator(`#pane-tree button[data-pane-id="${first.paneId}"]`);
  // Opening the drawer refreshes the list. Re-resolve the same pane if its row is replaced before touchStart.
  await row.tap({ trial: true });
  const box = await row.boundingBox();
  assert.ok(box);
  const sheet = page.locator('.pane-close-sheet[open]');
  const touch = await page.context().newCDPSession(page);
  try {
    await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
    try { await sheet.waitFor(); }
    finally { await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); }
  } finally { await touch.detach(); }
  await sheet.getByRole('button', { name: /새 탭/ }).waitFor();
  await sheet.getByRole('button', { name: /아래.*(?:패널|분할)/ }).waitFor();
  await sheet.getByRole('button', { name: /(?:패널|pane) 닫기/ }).waitFor();
  assert.equal(attached.at(-1), bottom.terminalId);
  const split = await perform(first, { command: 'split', direction: 'right' }, () =>
    sheet.getByRole('button', { name: /오른쪽.*(?:패널|분할)/ }).tap());
  assert.equal(split.tabId, first.tabId);
  await menu.tap();
  // The workspace action uses the first pane in its list, not the selected pane.
  const created = await perform(first, { command: 'new-tab' }, () => plus.tap());
  assert.notEqual(created.tabId, split.tabId);
  assert.equal(created.workspaceId, first.workspaceId);
  console.log('host Ctrl+P: off, conflict, escape, unsupported, paste, IME, picker, navigation and touch commands');
}

const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
  args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
    ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
try {
  for (const kind of ['api', 'default', 'host'] as const) {
    await withGateway(join(evidence, kind), async fixture => {
      const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
      page.setDefaultTimeout(12_000);
      try {
        if (kind === 'api') await checkTargeting(page, fixture);
        else {
          // withGateway prepares the config after herdr starts, before the gateway starts.
          if (kind === 'host') await fixture.rpc('server.reload_config', {});
          await checkBrowser(page, fixture, kind === 'host');
        }
      } finally { await page.close(); }
    }, kind === 'host' ? async ({ env }) => { await appendFile(env.HERDR_CONFIG_PATH!, hostKeys); } : undefined);
  }
} finally { await browser.close(); }
