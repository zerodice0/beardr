import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';
import type { DemoInput } from '../src/fake-transport.ts';
import { defaultEntries } from '../src/keybar-model.ts';
import { checkAgentPicker } from './agent-picker-browser.ts';
import { checkDpad } from './dpad-browser.ts';
import { checkHerdrControls } from './herdr-browser.ts';
import { checkKeyboardViewport } from './keyboard-viewport-browser.ts';
import { checkPaneShortcuts } from './pane-shortcuts-browser.ts';
import { checkPushSelection } from './push-selection-browser.ts';
import { checkSidebar, checkTerminalRows, closeSettings, openSettings } from './sidebar-browser.ts';
import { checkTerminalControls } from './terminal-controls-browser.ts';
import { checkDesktopLinks as checkKeyboardBranchDesktopLinks, checkKeyboardOpen, checkPiKeyboardOpen, checkTouchMouseMode } from './terminal-keyboard-browser.ts';
import { checkTerminalFontFallback } from './terminal-font-browser.ts';
import { checkDesktopLinks, checkMobileLinks, checkMobileSelection } from './terminal-touch-browser.ts';

declare global { interface Window { demoInputs: DemoInput[]; endDemoPane: () => void; finishDemoBindings: () => void } }
const root = fileURLToPath(new URL('../', import.meta.url));
const evidence = fileURLToPath(new URL('../../spike/output/phase1-final/', import.meta.url));
const server = await createServer({ root, server: { host: '127.0.0.1', port: 0 } });

async function ready(page: Page) {
  await page.locator('#connection-indicator[data-ready="true"]').waitFor();
  await page.locator('#terminal canvas').first().waitFor();
  await page.waitForFunction(() => document.querySelector('#dimensions')?.textContent?.includes('×'));
}
function key(page: Page, name: string) { return page.locator('#keybar').getByRole('button', { name, exact: true }); }
const piPresetLabels = ['Esc', '^C', '줄바꿈', 'Ctrl', 'Alt', 'Shift'];
const piStorage = 'beardr.keybar.v1:pi';
const customizedPiBar = JSON.stringify([
  ...defaultEntries('pi'),
  ...[
    ['app.interrupt', '중단'], ['app.thinking.cycle', '생각 수준'],
    ['tui.altScreen.pageUp', 'PgUp'], ['app.message.followUp', '후속 메시지'],
  ].map(([value, label]) => ({ id: value, type: 'action', value, label })),
]);
const keyLabels = (page: Page) => page.locator('#keybar button > span:first-child').allTextContents();
// The key combination is the button's description and hover text, not a second visible line.
function keyDescription(page: Page, name: string) {
  return key(page, name).evaluate(button => ({
    visible: button.textContent,
    title: button.getAttribute('title'),
    description: document.getElementById(button.getAttribute('aria-describedby') ?? '')?.textContent ?? '',
  }));
}

async function reachLastKey(page: Page) {
  const next = page.getByRole('button', { name: '다음 키 보기' });
  const bar = page.locator('#keybar');
  const atEnd = () => bar.evaluate(el => el.scrollLeft + el.clientWidth >= el.scrollWidth - 1);
  for (let step = 0; step < 10 && !await atEnd() && await next.isVisible(); step++) {
    await next.click();
  }
  assert.equal(await atEnd(), true);
  assert.equal(await bar.evaluate(el => {
    const region = el.getBoundingClientRect();
    const last = el.lastElementChild?.getBoundingClientRect();
    return !!last && last.left >= region.left && last.right <= region.right;
  }), true);
}

async function softKey(page: Page, key: 'Unidentified' | 'Process', data: string) {
  await page.locator('#terminal textarea').evaluate((input, event) => {
    input.dispatchEvent(new KeyboardEvent('keydown', { key: event.key, bubbles: true, cancelable: true, keyCode: 229 }));
    input.dispatchEvent(new InputEvent('beforeinput', { inputType: 'insertText', data: event.data, bubbles: true, cancelable: true }));
  }, { key, data });
}

function bindingsWorkspace(page: Page, host: string) {
  return page.locator('#pane-tree .host').filter({ has: page.locator('.host-name').getByText(host, { exact: true }) })
    .getByRole('button', { name: '키 설정', exact: true });
}

async function checkPaneRefresh(page: Page, origin: string) {
  await page.clock.install();
  await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
    import { FakeTransport } from '/src/fake-transport.ts';
    import { start, showStartupError } from '/src/main.ts';
    class RefreshTransport extends FakeTransport {
      revision = 0;
      async listPanes() {
        this.revision++;
        return (await super.listPanes()).filter(pane => pane.host.id === 'local').map(pane => pane.paneId === 'p1'
          ? { ...pane, label: 'pane ' + this.revision, summary: 'summary ' + this.revision,
            agentStatus: this.revision === 1 ? 'working' : 'done' } : pane);
      }
      async listHosts() {
        const local = { id: 'local', label: 'lab', platform: 'linux', status: 'local', stale: false };
        return this.revision < 3 ? [local] : [local, { ...local, id: 'remote', label: 'Remote', status: 'offline' }];
      }
      attach(...args) {
        const stream = super.attach(...args);
        window.endDemoPane = stream.close;
        return stream;
      }
    }
    for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
    document.getElementById('access-screen').hidden = true;
    start(new RefreshTransport(), { demo: true }).catch(showStartupError);` }));
  await page.goto(origin);
  await ready(page);
  const chooser = page.locator('#pane-toggle');
  const summary = (revision: number) => page.getByText(`summary ${revision}`, { exact: true })
    .and(page.locator('#pane-status')).waitFor({ timeout: 5000 });
  assert.equal(await chooser.getAttribute('aria-expanded'), 'true');
  const activePane = page.getByRole('button', { name: 'pane 1', exact: true });
  await activePane.focus();
  assert.equal(await activePane.evaluate(el => el === document.activeElement), true);
  await page.setViewportSize({ width: 1023, height: 844 });
  await page.locator('#pane-toggle[aria-expanded="false"]').waitFor();
  assert.equal(await page.locator('#pane-panel').isVisible(), false);
  await page.clock.fastForward(5000);
  await summary(1);
  await page.clock.fastForward(5000);
  await summary(2);
  assert.equal(await page.locator('#pane-state .state-glyph').getAttribute('data-state'), 'done');
  await chooser.click();
  await summary(3);
  await page.keyboard.press('Escape');
  await page.clock.fastForward(5000);
  await summary(4);
  await page.evaluate(() => window.endDemoPane());
  await page.getByRole('button', { name: '다시 연결', exact: true }).click();
  await ready(page);
  assert.equal(await page.locator('#pane-status').textContent(), 'summary 4');
}

// Use the same application with a recording FakeTransport; the production
// entry does not expose a global or add test events to the application.
function recordDemoInput(page: Page, delayBindings = false, allowAttachment = false) {
  return page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
    import { FakeTransport } from '/src/fake-transport.ts';
    import { start, showStartupError } from '/src/main.ts';
    window.demoInputs = [];
    for (const id of ['workbench', 'pane-toggle', 'demo-badge']) document.getElementById(id).hidden = false;
    document.getElementById('access-screen').hidden = true;
    const transport = new FakeTransport(async input => {
      window.demoInputs.push(input);
      if (window.holdDemoSend) await window.holdDemoSend;
    });
    if (${allowAttachment}) {
      const attach = transport.attach.bind(transport);
      transport.attach = (...args) => Object.assign(attach(...args), { attachImage: async () => ({ usedFallback: false }) });
    }
    if (${delayBindings}) {
      const pending = new Promise(resolve => { window.finishDemoBindings = resolve; });
      const read = transport.readKeybindings.bind(transport);
      transport.readKeybindings = async (...args) => { await pending; return read(...args); };
    }
    start(transport, { demo: true }).catch(showStartupError);` }));
}

async function checkMobileIme(page: Page) {
  const editor = page.locator('#terminal textarea');
  const inputState = () => editor.evaluate(el => {
    const active = document.activeElement;
    return {
      editor: active === el,
      editable: active instanceof HTMLElement && (active.isContentEditable || active.matches('textarea, input')),
      mode: active?.getAttribute('inputmode') ?? '',
    };
  });
  const closed = { editor: false, editable: false, mode: '' };
  assert.deepEqual(await inputState(), closed, 'Mobile attach must not focus a text editor');
  const button = key(page, 'Esc');
  await button.tap({ timeout: 5_000 });
  assert.deepEqual(await inputState(), closed, 'A key bar tap must not focus an editor');
  const openKeyboard = page.getByRole('button', { name: '키보드 열기' });
  await openKeyboard.tap();
  assert.deepEqual(await inputState(), { editor: true, editable: true, mode: 'text' }, 'The keyboard button must focus the real editor');

  // Android Back can dismiss the keyboard without blurring. Chromium's mobile
  // emulation has no OS keyboard, so observe the cancellation at the DOM edge.
  const bar = page.locator('#keybar');
  const logical = () => page.evaluate(() => window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []));
  const tapState = () => bar.getAttribute('data-test-touchend');
  await bar.evaluate(el => {
    for (const surface of [el, document.getElementById('direction-pad')!]) {
      surface.addEventListener('touchend', event => el.setAttribute('data-test-touchend', String(event.defaultPrevented)));
    }
  });
  const beforeTap = (await logical()).length;
  await button.tap({ timeout: 5_000 });
  assert.equal(await tapState(), 'true', 'Key bar touchend must not reactivate the focused editor');
  assert.deepEqual((await logical()).slice(beforeTap), ['esc'], 'One touch tap must send exactly one key');
  assert.equal((await inputState()).editor, true, 'Touch cancellation must not steal editor focus');
  await editor.blur();
  await button.tap({ timeout: 5_000 });
  assert.deepEqual(await inputState(), closed, 'A tap after editor blur must not refocus it');

  const cdp = await page.context().newCDPSession(page);
  const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', x?: number, y?: number) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: x === undefined || y === undefined ? [] : [{ x, y }] });
  try {
    const beforeSwipe = await logical();
    const strip = await bar.boundingBox();
    assert.ok(strip);
    const x = strip.x + strip.width * 0.8, y = strip.y + strip.height / 2;
    assert.equal(await page.evaluate(({ x, y }) => !!document.elementFromPoint(x, y)?.closest('#keybar button'), { x, y }), true);
    await touch('touchStart', x, y);
    try {
      for (let step = 1; step <= 8; step++) await touch('touchMove', x - strip.width * 0.6 * step / 8, y);
    } finally { await touch('touchEnd'); }
    await page.waitForFunction(() => document.getElementById('keybar')!.scrollLeft > 20);
    assert.deepEqual(await logical(), beforeSwipe, 'A horizontal swipe over a key must scroll without sending it');

    const pad = page.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
    await pad.tap();
    const arrow = page.locator('#direction-pad').getByRole('button', { name: '위', exact: true });
    const box = await arrow.boundingBox();
    assert.ok(box);
    const beforeHold = (await logical()).length;
    await touch('touchStart', box.x + box.width / 2, box.y + box.height / 2);
    try {
      await page.waitForFunction(count => window.demoInputs.filter(input => input.kind === 'logical').length >= count + 2,
        beforeHold, { timeout: 3_000 });
    } finally { await touch('touchEnd'); }
    assert.equal(await tapState(), 'true', 'Releasing a held key must also cancel touchend');
    const held = (await logical()).slice(beforeHold);
    assert.ok(held.length >= 2 && held.every(item => item === 'up'), 'Holding a key must repeat only that key');
    // Check that release stops the timer across multiple repeat periods.
    await page.waitForTimeout(150);
    assert.deepEqual((await logical()).slice(beforeHold), held, 'Release must stop touch repeat');
    await pad.tap();

    const composition = page.locator('.ghostty-composition-view');
    const setComposition = async (text: string) => {
      await cdp.send('Input.imeSetComposition', { text, selectionStart: text.length, selectionEnd: text.length });
      await composition.waitFor({ state: text ? 'visible' : 'hidden' });
      if (text) assert.equal(await composition.textContent(), text);
    };
    const assertNoPreeditSent = async (text: string) => {
      assert.equal(await page.evaluate(text => window.demoInputs.some(input => input.kind === 'raw' && input.data.includes(text)), text),
        false, 'Navigation must not send the unfinished syllable to either pane');
    };
    const drawer = page.locator('#pane-drawer');
    const toggle = page.locator('#toggle-keybar');
    await openKeyboard.tap();
    await setComposition('간');
    const latch = key(page, 'Ctrl');
    await latch.tap();
    assert.equal(await latch.getAttribute('aria-pressed'), 'true');
    for (const expanded of [false, true]) {
      await toggle.tap();
      assert.equal(await toggle.getAttribute('aria-expanded'), String(expanded));
      assert.equal((await inputState()).editor, true, 'Toggling the key bar must keep the active editor focused');
      assert.equal(await composition.textContent(), '간');
      await assertNoPreeditSent('간');
    }
    assert.equal(await latch.getAttribute('aria-pressed'), 'false');
    for (const [trigger, target, text] of [['#pane-menu', '셸', '간'], ['#pane-toggle', 'Codex', '닭']] as const) {
      if (text !== '간') {
        await openKeyboard.tap();
        await setComposition(text);
      }
      await page.locator(trigger).tap();
      await drawer.waitFor();
      assert.equal(await drawer.evaluate(el => el.contains(document.activeElement)), true);
      await composition.waitFor({ state: 'hidden' });
      await assertNoPreeditSent(text);
      await drawer.getByRole('button', { name: target === '셸' ? '셸 터미널' : target, exact: true }).tap();
      await drawer.waitFor({ state: 'hidden' });
      await page.getByRole('main', { name: target, exact: true }).waitFor();
      await ready(page);
      await setComposition('');
      await assertNoPreeditSent(text);
    }

    const heading = page.locator('#pane-toggle');
    const navigate = async (text: string, action: () => Promise<void>, target: string) => {
      await editor.focus();
      await setComposition(text);
      await action();
      await page.getByRole('main', { name: target, exact: true }).waitFor();
      await ready(page);
      await composition.waitFor({ state: 'hidden' });
      await setComposition('');
      await assertNoPreeditSent(text);
      assert.equal(await drawer.isVisible(), false);
    };
    await navigate('곰', () => page.locator('#pane-chips').getByRole('button', { name: /셸$/u }).tap(), '셸');
    await navigate('별', async () => {
      await page.locator('#pane-menu').tap();
      await drawer.waitFor();
      await page.locator('#recent-panes').getByRole('button', { name: 'Codex', exact: true }).tap();
    }, 'Codex');
    const headingGesture = async (swipe: boolean) => {
      const box = await heading.boundingBox();
      assert.ok(box);
      const hx = box.x + box.width / 2, hy = box.y + box.height / 2;
      await touch('touchStart', hx, hy);
      try {
        if (swipe) {
          for (let i = 1; i <= 4; i++) await touch('touchMove', hx + i * 15, hy);
        } else await page.waitForTimeout(520);
      } finally { await touch('touchEnd'); }
    };
    await navigate('불', () => headingGesture(true), 'Claude Code');
    await navigate('달', () => headingGesture(false), 'Codex');
    await editor.focus();
    await setComposition('눈');
    await page.locator('#pane-menu').tap();
    await drawer.waitFor();
    await page.locator('#open-agent-picker').tap();
    const picker = page.locator('#agent-picker');
    await picker.waitFor();
    await composition.waitFor({ state: 'hidden' });
    await setComposition('');
    await assertNoPreeditSent('눈');
    await picker.getByRole('button', { name: '닫기', exact: true }).tap();
    await picker.waitFor({ state: 'hidden' });
    await page.locator('#close-drawer').tap();
    await drawer.waitFor({ state: 'hidden' });

    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator('#open-settings').waitFor();
    await editor.focus();
    await setComposition('숲');
    await page.locator('#open-agent-picker').click();
    await picker.waitFor();
    await composition.waitFor({ state: 'hidden' });
    await setComposition('');
    await assertNoPreeditSent('숲');
    await picker.getByRole('button', { name: '닫기', exact: true }).click();
    await picker.waitFor({ state: 'hidden' });
    await openKeyboard.tap();
    await setComposition('값');
    await page.locator('#open-settings').click();
    await page.locator('#settings-screen').waitFor();
    await setComposition('');
    await closeSettings(page);
    await assertNoPreeditSent('값');
    console.log('IME and key bar: preserved composition on key controls, discarded it on pane chips, recent panes, heading gestures, picker, drawer and settings');
  } finally { await cdp.detach(); }
}

try {
  await server.listen();
  const address = server.httpServer?.address();
  if (typeof address !== 'object' || !address) throw new Error('Vite did not start');
  const origin = `http://127.0.0.1:${address.port}`;
  await mkdir(evidence, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true,
    ignoreDefaultArgs: ['--disable-popup-blocking'],
    args: process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [],
  });
  try {
    const desktop = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    const errors: string[] = [];
    desktop.on('pageerror', error => errors.push(error.message));
    await desktop.goto(origin);
    await ready(desktop);
    assert.deepEqual(await keyLabels(desktop), piPresetLabels);
    console.log('Renderer:', await desktop.evaluate(() => {
      const gl = document.createElement('canvas').getContext('webgl');
      const info = gl?.getExtension('WEBGL_debug_renderer_info');
      return gl && info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : 'unavailable';
    }));
    const fixture = await desktop.evaluate(async path => (await import(path)).checkFixture(), '/tests/fixture-browser.ts');
    console.log('herdr fixture:', JSON.stringify(fixture));
    assert.deepEqual(await keyDescription(desktop, 'Esc'), { visible: 'Esc', title: 'Esc', description: '' });
    // The heading says where the agent works and what it is doing: state and workspace, then the summary.
    // The local machine, the workspace number and the agent kind stay out of it.
    const heading = () => desktop.evaluate(() => ['pane-state', 'pane-path', 'pane-title', 'pane-status']
      .map(id => document.getElementById(id)!).map(node => node.hidden ? '' : node.textContent));
    assert.deepEqual(await heading(), ['작업 중', 'beardr›개발', '🟧 [메인] orange-beaver', '상단 바와 pane 목록을 herdr 사이드바처럼 다시 그리는 중']);
    const bar = await desktop.locator('.topbar').boundingBox();
    assert.ok(bar && bar.height <= 49, `top bar is ${bar?.height}px`);
    const codex = desktop.locator('#pane-tree').getByRole('button', { name: 'Codex', exact: true });
    assert.equal(await codex.getAttribute('data-state'), 'blocked');
    assert.equal(await codex.getAttribute('title'), '입력 필요');
    assert.equal(await codex.locator('.choice-line .visually-hidden').textContent(), '입력 필요');
    assert.equal(await codex.evaluate(button => button.getAttribute('aria-describedby')!.split(' ')
      .map(id => document.getElementById(id)?.textContent).join(' / ')), '입력 필요 / 명령 실행 승인을 기다립니다');
    // Multiple tabs get captions, including an ordinal for an unnamed tab.
    const tabs = await desktop.locator('.tab-row').allTextContents();
    assert.equal(tabs.length, 2);
    assert.ok(tabs.includes('개발') && tabs.some(name => /^탭 \d+$/.test(name)));
    assert.equal(await desktop.locator('.ws-num').count(), 0);
    assert.deepEqual(await desktop.locator('.space').first().locator('.tab > ul').evaluateAll(
      groups => groups.map(group => group.children.length)), [2, 2]);
    // Image attachment stays with the input controls; key bar editing is in settings only.
    assert.equal(await desktop.locator('.key-actions > #attach-image + #image-picker').count(), 1);
    assert.equal(await desktop.getByRole('button', { name: '키 바 편집', exact: true }).count(), 0);
    assert.equal(await desktop.locator('#open-keyboard').isVisible(), false);
    assert.equal(await desktop.locator('#attach-image').isVisible(), false);
    const fixedPad = await desktop.locator('#dpad-action button').boundingBox();
    const collapse = await desktop.locator('#toggle-keybar').boundingBox();
    assert.ok(fixedPad && collapse && Math.abs(fixedPad.x + fixedPad.width - collapse.x) < 1);
    // The grid size is not chrome: it appears mid-terminal only while the font size changes.
    const readout = desktop.locator('#grid-readout');
    assert.equal(await readout.evaluate(el => getComputedStyle(el).opacity), '0');
    await openSettings(desktop);
    await desktop.getByRole('button', { name: '터미널 글꼴 키우기' }).click();
    await desktop.locator('#grid-readout.show').waitFor({ state: 'attached' });
    assert.match(await readout.textContent() ?? '', /^\d+×\d+16 px$/);
    await desktop.getByRole('button', { name: '터미널 글꼴 줄이기' }).click();
    await closeSettings(desktop);
    await desktop.locator('#grid-readout:not(.show)').waitFor({ timeout: 2500 });
    await desktop.screenshot({ path: `${evidence}desktop-1440x900.png` });
    await reachLastKey(desktop);

    await recordDemoInput(desktop);
    await desktop.evaluate(([name, value]) => localStorage.setItem(name, value), [piStorage, customizedPiBar]);
    await desktop.reload();
    await ready(desktop);
    assert.equal(await desktop.evaluate(name => localStorage.getItem(name), piStorage), customizedPiBar);
    await desktop.locator('#keybar button[aria-label="생각 수준"][aria-disabled="false"]').waitFor();
    assert.deepEqual(await keyDescription(desktop, '중단'), { visible: '중단', title: 'Esc', description: 'Esc' });
    assert.deepEqual(await keyDescription(desktop, 'PgUp'), { visible: 'PgUp', title: 'PgUp', description: '' });
    await key(desktop, '생각 수준').click();
    await key(desktop, 'PgUp').click();
    await desktop.locator('#terminal textarea').focus();
    await desktop.keyboard.press('Control+PageUp');
    await desktop.keyboard.press('Shift+Delete');
    // Mode and device-attribute replies from the fixture can arrive during key input.
    assert.deepEqual(await desktop.evaluate(() => window.demoInputs.flatMap(input =>
      input.kind === 'raw' && !input.data.startsWith('\x1b[?') ? [input.data] : [])),
      ['\x1b[5~', '\x1b[5;5~', '\x1b[3;2~']);
    await bindingsWorkspace(desktop, 'review').click();
    await ready(desktop);
    // A saved machine is named before the workspace; an unnamed tab is not shown.
    assert.deepEqual(await heading(), ['대기', 'review›키 설정', 'pi · 키 변경', '키 설정을 바꾼 호스트']);
    await key(desktop, '생각 수준').click();
    await bindingsWorkspace(desktop, 'quiet').click();
    await ready(desktop);
    await desktop.waitForFunction(() => document.querySelector('#keybar button[aria-label="생각 수준"]')?.getAttribute('aria-disabled') === 'true');
    assert.deepEqual(await keyDescription(desktop, '생각 수준'), { visible: '생각 수준',
      title: '호스트 키 설정에서 이 동작을 빈 목록으로 껐습니다.', description: '보낼 수 없음. 호스트 키 설정에서 이 동작을 빈 목록으로 껐습니다.' });
    await key(desktop, '생각 수준').focus();
    await desktop.keyboard.press('Enter');
    await desktop.locator('#key-notice').filter({ hasText: '호스트 키 설정에서 이 동작을 빈 목록으로' }).waitFor();
    const logical = () => desktop.evaluate(() => window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []));
    assert.deepEqual(await logical(), ['shift+tab', 'ctrl+shift+x']);
    await bindingsWorkspace(desktop, 'wsl').click();
    await ready(desktop);
    await key(desktop, '후속 메시지').click();
    assert.equal((await logical()).at(-1), 'ctrl+q');
    const opener = desktop.locator('#settings-edit-keybar');
    const dialog = desktop.getByRole('dialog');
    const showEditor = async () => {
      await openSettings(desktop);
      await opener.click();
    };
    await showEditor();
    await dialog.getByRole('button', { name: '기본값으로 되돌리기' }).click();
    await dialog.getByRole('button', { name: '닫기', exact: true }).click();
    await closeSettings(desktop);
    assert.deepEqual(await keyLabels(desktop), piPresetLabels);
    assert.deepEqual(JSON.parse((await desktop.evaluate(name => localStorage.getItem(name), piStorage))!), defaultEntries('pi'));

    const shell = desktop.getByRole('button', { name: '셸 터미널', exact: true });
    await shell.click();
    await ready(desktop);
    // A plain shell has no agent state; without a summary its name is what line 2 says.
    assert.deepEqual(await heading(), ['', 'beardr›개발', '', '셸']);
    await key(desktop, 'Ctrl').click();
    const pad = desktop.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
    await pad.focus();
    await desktop.keyboard.press('Space');
    const up = desktop.locator('#direction-pad').getByRole('button', { name: '위', exact: true });
    assert.equal(await up.evaluate(button => button === document.activeElement), true);
    await desktop.keyboard.press('Enter');
    await desktop.keyboard.press('Escape');
    assert.equal(await pad.evaluate(button => button === document.activeElement), true);
    await key(desktop, '^C').click();
    assert.deepEqual((await logical()).slice(-2), ['ctrl+up', 'ctrl+c']);
    assert.equal(await key(desktop, 'Ctrl').getAttribute('aria-pressed'), 'true');
    await softKey(desktop, 'Unidentified', 'c');
    await key(desktop, 'Alt').click();
    await key(desktop, 'Shift').click();
    await softKey(desktop, 'Process', 'd');
    await desktop.locator('#terminal textarea').evaluate(input => {
      input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      input.dispatchEvent(new InputEvent('beforeinput', { inputType: 'insertText', data: 'ᄒ', isComposing: true, bubbles: true }));
      input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '한' }));
      input.dispatchEvent(new InputEvent('beforeinput', { inputType: 'insertFromPaste', data: 'p', bubbles: true, cancelable: true }));
    });
    assert.deepEqual((await logical()).slice(-2), ['ctrl+c', 'ctrl+alt+shift+d']);
    const softRaw = await desktop.evaluate(() => window.demoInputs.filter(input => input.kind === 'raw').map(input => input.data));
    assert.ok(softRaw.includes('한'));
    assert.ok(softRaw.some(value => value.includes('p')));
    assert.ok(!softRaw.includes('ᄒ'));
    await key(desktop, 'Ctrl').click();
    await key(desktop, 'Alt').click();
    await key(desktop, 'Shift').click();
    await pad.click();
    const arrow = await up.boundingBox();
    assert.ok(arrow);
    const priorLength = (await logical()).length;
    await desktop.mouse.move(arrow.x + arrow.width / 2, arrow.y + arrow.height / 2);
    await desktop.mouse.down();
    try {
      await desktop.waitForFunction(count => window.demoInputs.filter(input => input.kind === 'logical').length >= count + 2, priorLength);
    } finally { await desktop.mouse.up(); }
    assert.ok((await logical()).slice(priorLength).every(item => item === 'up'));
    const afterHold = (await logical()).length;
    await desktop.mouse.down();
    await desktop.mouse.move(arrow.x + arrow.width + 20, arrow.y + arrow.height / 2, { steps: 4 });
    await desktop.mouse.up();
    assert.equal((await logical()).length, afterHold);
    await desktop.evaluate(() => {
      const state = window as Window & { holdDemoSend?: Promise<void>; releaseDemoSend?: () => void };
      state.holdDemoSend = new Promise(resolve => { state.releaseDemoSend = resolve; });
    });
    await desktop.mouse.move(arrow.x + arrow.width / 2, arrow.y + arrow.height / 2);
    await desktop.mouse.down();
    try {
      await desktop.waitForFunction(count => window.demoInputs.filter(input => input.kind === 'logical').length === count + 1, afterHold);
      // Let several 50ms repeat periods pass while completion is blocked.
      await desktop.waitForTimeout(220);
    } finally {
      await desktop.mouse.up();
      await desktop.evaluate(() => (window as Window & { releaseDemoSend?: () => void }).releaseDemoSend?.());
    }
    await pad.click();
    await key(desktop, 'Tab').click();
    assert.deepEqual((await logical()).slice(afterHold), ['up', 'tab']);

    await desktop.locator('#terminal textarea').focus();
    await desktop.keyboard.type('text');
    await desktop.keyboard.press('Shift+Enter');
    await desktop.locator('#terminal textarea').evaluate(el => {
      const data = new DataTransfer();
      data.setData('text/plain', '붙여넣기');
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
    });
    assert.equal((await logical()).at(-1), 'shift+enter');
    const raw = await desktop.evaluate(() => window.demoInputs.flatMap(input => input.kind === 'raw' ? input.data : []).join(''));
    assert.ok(raw.includes('text'));
    assert.ok(raw.includes('붙여넣기'));
    await desktop.keyboard.press('F6');
    assert.equal(await opener.evaluate(el => document.activeElement === el), false);
    assert.equal(await desktop.evaluate(() => {
      const input = window.demoInputs.at(-1);
      return input?.kind === 'raw' && input.data;
    }), '\x1b[17~');
    await desktop.evaluate(() => Object.defineProperty(crypto, 'randomUUID', { value: undefined, configurable: true }));
    await showEditor();
    await dialog.waitFor();
    const character = dialog.getByRole('textbox', { name: '글자 한 개' });
    const modifier = (name: string) => dialog.getByRole('button', { name, exact: true });
    await modifier('Ctrl').press('Space');
    assert.equal(await modifier('Ctrl').getAttribute('aria-pressed'), 'true');
    await character.fill('W');
    assert.equal(await dialog.locator('#chord-preview > span').textContent(), 'Ctrl+W');
    await dialog.locator('#key-label').fill('단어 지우기');
    await dialog.getByRole('button', { name: '키 추가', exact: true }).click();
    await dialog.getByRole('button', { name: '단어 지우기 위로' }).click();
    await dialog.getByRole('button', { name: 'Esc 삭제' }).click();
    const name = dialog.getByRole('textbox', { name: '1번째 버튼 이름', exact: true });
    await name.fill('탭 이름');
    await name.press('Tab');
    await desktop.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    assert.equal(await opener.evaluate(el => document.activeElement === el), true);
    await closeSettings(desktop);
    const shellKeys = () => desktop.locator('#keybar button').evaluateAll(elements => elements.map(item => item.getAttribute('aria-label')));
    const saved = await shellKeys();
    assert.equal(saved[0], '탭 이름');
    assert.equal(saved.at(-2), '단어 지우기');
    assert.ok(!saved.includes('Esc'));
    await desktop.reload();
    await ready(desktop);
    await shell.click();
    assert.deepEqual(await shellKeys(), saved);
    await showEditor();
    const special = dialog.getByRole('combobox', { name: '특수키' });
    const addKey = dialog.getByRole('button', { name: '키 추가', exact: true });
    await character.fill('unknown+t');
    await addKey.click();
    assert.match(await dialog.getByRole('alert').textContent() ?? '', /Ctrl, Alt, Shift, Super\/Cmd/);
    assert.equal(await character.getAttribute('aria-invalid'), 'true');
    assert.equal(await character.evaluate(el => document.activeElement === el), true);
    await special.selectOption('f12');
    assert.equal(await character.inputValue(), '');
    assert.equal(await dialog.locator('#chord-preview > span').textContent(), 'F12');
    await character.fill('t');
    assert.equal(await special.inputValue(), '');
    for (const name of ['Ctrl', 'Shift', 'Super/Cmd']) await modifier(name).click();
    await dialog.locator('#key-label').fill('팀패널');
    assert.equal(await dialog.locator('#chord-preview > span').textContent(), '팀패널');
    assert.equal(await dialog.locator('#chord-preview > small').textContent(), 'Ctrl+Shift+Super+T');
    await addKey.click();
    assert.equal(await modifier('Ctrl').getAttribute('aria-pressed'), 'false');
    await dialog.getByText('ctrl+shift+super+t', { exact: true }).waitFor();
    assert.equal(await dialog.getByRole('alert').isVisible(), false);
    await dialog.getByRole('button', { name: '닫기', exact: true }).click();
    await closeSettings(desktop);
    assert.deepEqual(await keyDescription(desktop, '팀패널'),
      { visible: '팀패널', title: 'Ctrl+Shift+Super+T', description: 'Ctrl+Shift+Super+T' });
    await key(desktop, '팀패널').click();
    assert.equal((await logical()).at(-1), 'ctrl+shift+super+t');
    await desktop.reload();
    await ready(desktop);
    await shell.click();
    await key(desktop, '팀패널').waitFor();
    await showEditor();
    await dialog.getByText('ctrl+shift+super+t', { exact: true }).waitFor();
    await dialog.getByRole('button', { name: '기본값으로 되돌리기' }).click();
    await dialog.getByRole('button', { name: '닫기', exact: true }).click();
    await closeSettings(desktop);
    assert.equal((await shellKeys())[0], 'Esc');
    assert.ok(!(await shellKeys()).includes('단어 지우기'));
    for (const profile of ['Claude Code', 'Codex']) {
      await desktop.locator('#pane-tree').getByRole('button', { name: profile, exact: true }).click();
      await key(desktop, 'Shift+Tab').waitFor();
      assert.equal(await desktop.locator('#profile').textContent(), profile);
      assert.deepEqual(await keyDescription(desktop, 'Shift+Tab'), { visible: '⇧Tab', title: 'Shift+Tab', description: '' });
    }
    // Emulate macOS layout output while keeping the shell attached to a Linux host.
    await desktop.addInitScript(() => {
      Object.defineProperties(navigator, { platform: { value: 'MacIntel' }, maxTouchPoints: { value: 0 } });
    });
    await desktop.reload();
    await ready(desktop);
    await shell.click();
    await ready(desktop);
    const optionKey = (key: string, code: string) => desktop.locator('#terminal textarea').evaluate((input, event) =>
      !input.dispatchEvent(new KeyboardEvent('keydown', { ...event, altKey: true, bubbles: true, cancelable: true })), { key, code });
    for (const [key, code] of [['å', 'KeyA'], ['@', 'KeyL'], ['[', 'Digit5'], ['Enter', 'Enter'], ['ArrowUp', 'ArrowUp']]) {
      assert.equal(await optionKey(key, code), true);
    }
    await key(desktop, 'Alt').click();
    assert.equal(await optionKey('@', 'KeyL'), true);
    const optionInputs = await desktop.evaluate(() => window.demoInputs.filter(input =>
      // The attach fixture also generates terminal query replies, independent of key input.
      input.kind !== 'raw' || !input.data.startsWith('\x1b[?')));
    assert.deepEqual(optionInputs, [
      { kind: 'raw', data: 'å' }, { kind: 'raw', data: '@' }, { kind: 'raw', data: '[' },
      { kind: 'logical', keys: ['alt+enter'] }, { kind: 'logical', keys: ['alt+up'] }, { kind: 'logical', keys: ['alt+l'] },
    ]);
    assert.deepEqual(errors, []);
    await desktop.close();

    const phone = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
    await phone.addInitScript(([name, value]) => localStorage.setItem(name, value), [piStorage, customizedPiBar]);
    await phone.goto(origin);
    await ready(phone);
    await phone.waitForFunction(() => document.querySelector('#keybar button[aria-label="생각 수준"]')?.getAttribute('aria-disabled') === 'false');
    await phone.screenshot({ path: `${evidence}phone-390x844.png` });
    assert.equal(await phone.evaluate(() => document.documentElement.scrollWidth), 390);
    const next = phone.getByRole('button', { name: '다음 키 보기' });
    assert.equal(await next.isVisible(), true);
    await key(phone, '줄바꿈').scrollIntoViewIfNeeded();
    assert.deepEqual(await key(phone, '줄바꿈').evaluate(button => {
      const bar = button.closest('ul')!.getBoundingClientRect();
      const right = document.querySelector('#next-keys')!.getBoundingClientRect();
      return {
        separated: bar.right < right.left,
        labels: [...button.children].map(label => {
          const box = label.getBoundingClientRect();
          return [label.textContent, box.width > 0 && box.left >= bar.left && box.right <= bar.right];
        }),
      };
    }), { separated: true, labels: [['줄바꿈', true]] });
    const sizes = await phone.locator('.key-controls button:not([hidden])').evaluateAll(items => items.map(button => {
      const { width, height } = button.getBoundingClientRect();
      return [width, height];
    }));
    assert.ok(sizes.every(([width, height]) => width >= 44 && height >= 44));
    const fixedAtStart = await phone.locator('#dpad-action button').boundingBox();
    await reachLastKey(phone);
    assert.deepEqual(await phone.locator('#dpad-action button').boundingBox(), fixedAtStart);
    const waitForNext = (disabled: boolean) => phone.waitForFunction(state =>
      document.querySelector('#next-keys')?.getAttribute('aria-disabled') === String(state), disabled);
    await waitForNext(true);
    await phone.screenshot({ path: `${evidence}phone-390x844-end.png` });
    await phone.getByRole('button', { name: '이전 키 보기' }).click();
    await waitForNext(false);
    const chooser = phone.locator('#pane-toggle');
    await chooser.tap();
    assert.equal(await chooser.getAttribute('aria-expanded'), 'true');
    await bindingsWorkspace(phone, 'quiet').tap();
    await phone.locator('#pane-drawer').waitFor({ state: 'hidden' });
    assert.equal(await chooser.getAttribute('aria-expanded'), 'false');
    await phone.waitForFunction(() => document.querySelector('#keybar button[aria-label="생각 수준"]')?.getAttribute('title')?.includes('빈 목록'));
    await key(phone, '생각 수준').tap({ force: true });
    const reason = phone.locator('#key-notice');
    await reason.filter({ hasText: '빈 목록으로 껐습니다.' }).waitFor();
    assert.equal(await reason.evaluate(el => el.scrollWidth <= el.clientWidth), true);
    const damaged = '[{"id":"survivor","label":"보존 키","type":"key","value":"ctrl+home"},null]';
    await phone.evaluate(raw => localStorage.setItem('beardr.keybar.v1:shell', raw), damaged);
    await chooser.tap();
    await phone.getByRole('button', { name: '셸 터미널', exact: true }).tap();
    await phone.getByRole('main', { name: '셸', exact: true }).waitFor();
    await phone.getByRole('region', { name: '셸', exact: true }).waitFor();
    assert.equal(await phone.locator('#profile').textContent(), '셸과 기타');
    await key(phone, '보존 키').waitFor();
    await phone.locator('#storage-notice').filter({ hasText: '원본을 따로 보관합니다.' }).waitFor();
    await openSettings(phone);
    await phone.getByRole('button', { name: '키 바 편집' }).tap();
    const phoneEditor = phone.getByRole('dialog');
    assert.equal(await phoneEditor.evaluate(el => el.scrollWidth <= el.clientWidth), true);
    const modifierSizes = await phoneEditor.locator('[data-modifier]').evaluateAll(buttons =>
      buttons.map(button => [button.getBoundingClientRect().width, button.getBoundingClientRect().height]));
    assert.ok(modifierSizes.every(([width, height]) => width >= 44 && height >= 44));
    const specialKeys = phoneEditor.getByRole('combobox', { name: '특수키' });
    assert.deepEqual(await specialKeys.locator('option').evaluateAll(options => options.map(option => (option as HTMLOptionElement).value)),
      ['', 'esc', 'tab', 'enter', 'backspace', 'delete', 'insert', 'space', 'plus', 'clear', 'dpad', 'up', 'down', 'left', 'right',
        'home', 'end', 'pageup', 'pagedown', ...Array.from({ length: 12 }, (_, i) => `f${i + 1}`)]);
    await specialKeys.selectOption('pageup');
    await phoneEditor.getByRole('button', { name: 'Alt', exact: true }).tap();
    assert.equal(await phoneEditor.locator('#chord-preview > span').textContent(), 'Alt+PgUp');
    await phoneEditor.getByRole('button', { name: '기본값으로 되돌리기' }).tap();
    assert.deepEqual(await phone.evaluate(() => Object.keys(localStorage)
      .filter(key => /^beardr\.keybar\.v1\.backup:shell:\d+$/.test(key))
      .map(key => localStorage.getItem(key))), [damaged]);
    console.log('Browser checks passed: navigation, bindings, soft/hardware input, macOS Option, repeat, storage and mobile reachability');
    await phone.close();
    const refreshPage = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    try { await checkPaneRefresh(refreshPage, origin); } finally { await refreshPage.close(); }
    await checkPushSelection(browser, origin);
    await checkTerminalRows(browser, origin);
    await checkSidebar(browser, origin);
    await checkAgentPicker(browser, origin);
    await checkHerdrControls(browser, origin);
    await checkPaneShortcuts(browser, origin);
    const imePhone = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
    try {
      await recordDemoInput(imePhone);
      await imePhone.goto(origin);
      await ready(imePhone);
      await checkMobileIme(imePhone);
    } finally { await imePhone.close(); }
    const dpadPhone = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
    try {
      await recordDemoInput(dpadPhone, true, true);
      const preset = defaultEntries('pi').filter(item => item.type !== 'herdr');
      // Keep the legacy pad second and overflow even when the strip gets the full phone width.
      const extraKeys = ['F5', 'F6', 'F7', 'F8'].map(label => ({ id: label, type: 'key', value: label.toLowerCase(), label }));
      const legacy = JSON.stringify([preset[0], preset.at(-1), ...preset.slice(1, -1), ...extraKeys]);
      await dpadPhone.addInitScript(([name, value]) => {
        if (!localStorage.getItem(name)) localStorage.setItem(name, value);
      }, [piStorage, legacy]);
      await dpadPhone.goto(origin);
      await ready(dpadPhone);
      assert.equal(await dpadPhone.evaluate(name => localStorage.getItem(name), piStorage), legacy);
      await checkDpad(dpadPhone);
    } finally { await dpadPhone.close(); }
    await checkTouchMouseMode(browser, origin);
    await checkKeyboardOpen(browser, origin);
    await checkPiKeyboardOpen(browser, origin);
    await checkKeyboardBranchDesktopLinks(browser, origin);
    await checkTerminalControls(browser, origin);
    await checkTerminalFontFallback(browser, origin);
    await checkKeyboardViewport(browser, origin);
    await checkMobileLinks(browser, origin);
    await checkDesktopLinks(browser, origin);
    await checkMobileSelection(browser, origin);
  } finally { await browser.close(); }
} finally { await server.close(); }
