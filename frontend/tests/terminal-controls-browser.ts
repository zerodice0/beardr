import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { Browser, Page } from 'playwright';
import { closeSettings, openSettings } from './sidebar-browser.ts';

declare global { interface Window { terminalResizes: number[][] } }
const evidence = fileURLToPath(new URL('../../spike/output/terminal-controls/', import.meta.url));
const keybarEvidence = fileURLToPath(new URL('../../spike/output/keybar-toggle/', import.meta.url));

async function settle(page: Page) {
  await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
}

async function checkPinch(page: Page, grid: () => Promise<number[]>) {
  const canvas = page.locator('#terminal canvas');
  const initialGrid = await grid();
  const start = await page.evaluate(() => window.terminalResizes.length);
  const client = await page.context().newCDPSession(page);
  const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', positions: number[]) => client.send('Input.dispatchTouchEvent', {
    type, touchPoints: positions.map((x, id) => ({ x, id, y: 140 })),
  });
  try {
    await touch('touchStart', [146]);
    await touch('touchStart', [146, 246]);
    for (const spread of [[136, 256], [131, 261], [126, 266]]) {
      await touch('touchMove', spread);
      await settle(page);
      assert.deepEqual(await grid(), initialGrid);
      assert.equal(await page.evaluate(() => window.terminalResizes.length), start);
    }
    assert.equal(await canvas.evaluate(el => el.style.transform), 'scale(1.4)');
    assert.equal(await page.evaluate(() => visualViewport?.scale), 1);
    // A viewport resize during preview is deferred too, then folded into the one final update.
    const viewport = page.viewportSize()!;
    await page.setViewportSize({ width: viewport.width, height: viewport.height - 100 });
    await settle(page);
    assert.deepEqual(await grid(), initialGrid);
    assert.equal(await page.evaluate(() => window.terminalResizes.length), start);
    await touch('touchEnd', []);
    await page.waitForFunction(from => window.terminalResizes.length > from, start);
    const finalGrid = await grid();
    assert.ok(finalGrid[0] < initialGrid[0] && finalGrid[1] < initialGrid[1]);
    assert.deepEqual(await page.evaluate(from => window.terminalResizes.slice(from), start), [finalGrid]);
    assert.equal(await canvas.evaluate(el => el.style.transform), '');
    assert.equal(await page.evaluate(() => visualViewport?.scale), 1);
    assert.equal(await page.locator('#terminal textarea').evaluate(input => document.activeElement === input), false);
  } finally { await client.detach(); }

  // A cancelled pinch and a one-finger gesture must not change preferences or send a resize.
  const { preview, ...result } = await canvas.evaluate(el => {
    const first = new Touch({ identifier: 1, target: el, clientX: 100, clientY: 150 });
    const second = new Touch({ identifier: 2, target: el, clientX: 200, clientY: 150 });
    const closer = new Touch({ identifier: 2, target: el, clientX: 170, clientY: 150 });
    const fire = (type: string, touches: Touch[]) => el.dispatchEvent(new TouchEvent(type, { touches, bubbles: true, cancelable: true }));
    const singleStart = fire('touchstart', [first]);
    const singleMove = fire('touchmove', [first]);
    const dualStart = fire('touchstart', [first, second]);
    const dualMove = fire('touchmove', [first, closer]);
    const preview = new DOMMatrixReadOnly(getComputedStyle(el).transform).a;
    const beforeRelease = window.terminalResizes.length;
    const firstEnd = fire('touchend', [first]);
    const beforeCancel = window.terminalResizes.length;
    const cancel = fire('touchcancel', []);
    return { singleStart, singleMove, dualStart, dualMove, preview, firstEnd, cancel, beforeRelease, beforeCancel, after: el.style.transform };
  });
  assert.ok(Math.abs(preview - 15 / 21) < 0.00001);
  assert.deepEqual(result, { singleStart: true, singleMove: true, dualStart: false, dualMove: false,
    firstEnd: false, cancel: false, beforeRelease: start + 1, beforeCancel: start + 1, after: '' });
  await settle(page);
  assert.equal(await page.evaluate(() => window.terminalResizes.length), start + 1);
  assert.equal(await page.locator('#font-size').textContent(), '21 px');
  assert.equal(await page.locator('#grid-readout.show').count(), 0);

  // Fingers may start over different terminal elements (canvas and its gutter).
  await canvas.evaluate(el => {
    const gutter = el.parentElement!;
    const first = new Touch({ identifier: 1, target: el, clientX: 100, clientY: 150 });
    const second = new Touch({ identifier: 2, target: gutter, clientX: 200, clientY: 150 });
    const closer = new Touch({ identifier: 2, target: gutter, clientX: 180, clientY: 150 });
    for (const [type, touches] of [['touchstart', [first, second]], ['touchmove', [first, closer]], ['touchend', []]] as const) {
      gutter.dispatchEvent(new TouchEvent(type, { touches: [...touches], bubbles: true, cancelable: true }));
    }
  });
  await settle(page);
  assert.equal(await page.locator('#font-size').textContent(), '17 px');
  const smallerGrid = await grid();
  assert.deepEqual(await page.evaluate(from => window.terminalResizes.slice(from), start + 1), [smallerGrid]);
}

async function checkKeybarControls(page: Page, ready: () => Promise<void>, grid: () => Promise<number[]>, touch: boolean) {
  const viewport = page.viewportSize()!;
  const initialGrid = await grid();
  const deck = page.locator('.key-deck');
  const strip = page.locator('#key-strip');
  const keyboard = deck.getByRole('button', { name: '키보드 열기' });
  const collapse = deck.getByRole('button', { name: '키 바 접기' });
  const expand = deck.getByRole('button', { name: '키 바 펼치기' });
  const terminalInput = page.locator('#terminal textarea');
  const capture = (state: 'expanded' | 'collapsed') => viewport.width !== 882 &&
    page.screenshot({ path: `${keybarEvidence}${viewport.width}x${viewport.height}-${state}.png` });

  assert.equal(await page.locator('.topbar #toggle-keybar, #edit-keybar').count(), 0);
  assert.equal(await collapse.getAttribute('aria-expanded'), 'true');
  assert.equal(await collapse.getAttribute('aria-controls'), 'key-strip');
  assert.equal(await collapse.getAttribute('title'), '키 바 접기');
  const collapseBox = (await collapse.boundingBox())!;
  const stripBox = (await strip.boundingBox())!;
  const expandedDeck = (await deck.boundingBox())!;
  assert.ok(collapseBox.width >= 44 && collapseBox.height >= 44);
  const wrapped = stripBox.y + stripBox.height <= collapseBox.y;
  assert.ok(wrapped ? viewport.width === 390 : stripBox.x + stripBox.width <= collapseBox.x);
  assert.equal(await keyboard.isVisible(), touch);
  const keyboardBox = touch ? (await keyboard.boundingBox())! : undefined;
  if (keyboardBox) {
    assert.ok(keyboardBox.width >= 44 && keyboardBox.height >= 44);
    assert.ok(wrapped || stripBox.x + stripBox.width <= keyboardBox.x);
    assert.ok(keyboardBox.x + keyboardBox.width <= collapseBox.x);
    assert.equal(keyboardBox.y, collapseBox.y);
  }
  assert.equal(expandedDeck.y + expandedDeck.height, viewport.height);
  if (viewport.width === 390) {
    const bar = strip.locator('#keybar');
    assert.ok(await bar.evaluate(el => { el.scrollLeft = el.scrollWidth; return el.scrollLeft; }) > 0);
    assert.deepEqual(await collapse.boundingBox(), collapseBox);
    assert.deepEqual(await keyboard.boundingBox(), keyboardBox);
    await bar.evaluate(el => { el.scrollLeft = 0; });
  }
  await capture('expanded');

  await terminalInput.focus();
  await (touch ? collapse.tap() : collapse.click());
  await settle(page);
  assert.equal(await terminalInput.evaluate(el => document.activeElement === el), true);
  assert.equal(await strip.isVisible(), false);
  assert.equal(await keyboard.isVisible(), false);
  assert.equal(await expand.getAttribute('aria-expanded'), 'false');
  assert.equal(await expand.getAttribute('title'), '키 바 펼치기');
  const expandBox = (await expand.boundingBox())!;
  const collapsedDeck = (await deck.boundingBox())!;
  assert.equal(expandBox.x, collapseBox.x);
  assert.equal(expandBox.y + expandBox.height, viewport.height);
  assert.ok(expandBox.width >= 44 && expandBox.height >= 44);
  assert.ok(collapsedDeck.height < expandBox.height);
  const collapsedGrid = await grid();
  assert.equal(collapsedGrid[0], initialGrid[0]);
  assert.ok(collapsedGrid[1] > initialGrid[1]);
  await capture('collapsed');
  if (touch) await page.screenshot({ path: `${evidence}${viewport.width}x${viewport.height}-keybar-collapsed.png` });

  await page.reload();
  await ready();
  assert.deepEqual(await grid(), collapsedGrid);
  assert.equal(await page.locator('#font-size').textContent(), '15 px');
  assert.equal(await strip.isVisible(), false);
  await expand.press('Enter');
  await settle(page);
  assert.equal(await collapse.getAttribute('aria-expanded'), 'true');
  assert.equal(await collapse.evaluate(el => document.activeElement === el), true);
  assert.equal(await keyboard.isVisible(), touch);
  assert.deepEqual(await grid(), initialGrid);
}

export async function checkNarrowKeybar(browser: Browser, origin: string) {
  await mkdir(keybarEvidence, { recursive: true });
  for (const width of [320, 360, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 720 }, isMobile: true, hasTouch: true });
    try {
      await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
        import { FakeTransport } from '/src/fake-transport.ts';
        import { start, showStartupError } from '/src/main.ts';
        const transport = new FakeTransport(input => document.body.dataset.keys = input.keys?.join(','));
        transport.supportsPiReply = true;
        const attach = transport.attach.bind(transport);
        transport.attach = (...args) => Object.assign(attach(...args), {
          attachImage: async () => ({ usedFallback: false }),
          scroll: async request => {
            if (request.action === 'pi-reply') {
              if (document.body.dataset.jump !== 'retry') throw new Error('no reply');
              document.body.dataset.jump = 'reply';
            }
            return 0;
          },
        });
        for (const id of ['workbench', 'pane-toggle', 'demo-badge']) document.getElementById(id).hidden = false;
        document.getElementById('access-screen').hidden = true;
        start(transport, { demo: true }).catch(showStartupError);` }));
      await page.goto(origin);
      await page.locator('#connection-indicator[data-ready="true"]').waitFor();
      await page.locator('#attach-image').waitFor();
      const bar = page.locator('#keybar');
      const controls = page.locator('#key-actions');
      const fixed = (await controls.boundingBox())!;
      assert.ok(fixed.x >= 0 && fixed.x + fixed.width <= width);
      const inside = async (button: string) => {
        const key = bar.locator(button);
        const box = (await key.boundingBox())!;
        const visible = (await bar.boundingBox())!;
        assert.ok(box.width >= 44 && box.height >= 44 && box.x >= visible.x && box.x + box.width <= visible.x + visible.width);
        await key.tap();
      };
      await page.screenshot({ path: `${keybarEvidence}${width}-all-actions.png` });
      await inside('button[title="Esc"]');
      await page.locator('body[data-keys="esc"]').waitFor();
      const next = page.locator('#next-keys');
      for (let i = 0; i < 24 && await next.getAttribute('aria-disabled') !== 'true'; i++) {
        await next.tap();
        await settle(page);
      }
      const terminal = page.locator('#terminal');
      const before = await terminal.boundingBox();
      await inside('button[data-entry-id="pi-reply"]');
      await page.locator('#key-notice').waitFor();
      assert.deepEqual(await terminal.boundingBox(), before);
      await page.evaluate(() => { document.body.dataset.jump = 'retry'; });
      await inside('button[data-entry-id="pi-reply"]');
      await page.locator('body[data-jump="reply"]').waitFor();
      assert.deepEqual(await controls.boundingBox(), fixed);
      await page.screenshot({ path: `${keybarEvidence}${width}-reply.png` });
      await page.locator('#toggle-keybar').tap();
      assert.ok(await bar.isHidden());
      await page.locator('#toggle-keybar').tap();
      assert.ok(await bar.isVisible());
    } finally { await page.close(); }
  }
}

export async function checkTerminalControls(browser: Browser, origin: string) {
  await checkNarrowKeybar(browser, origin);
  await mkdir(evidence, { recursive: true });
  await mkdir(keybarEvidence, { recursive: true });
  for (const viewport of [{ width: 390, height: 844 }, { width: 882, height: 1104 }, { width: 1440, height: 900 }]) {
    const touch = viewport.width < 1024;
    const page = await browser.newPage({ viewport, deviceScaleFactor: 1, isMobile: touch, hasTouch: touch });
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    const capture = (name: string) => page.screenshot({ path: `${evidence}${viewport.width}x${viewport.height}-${name}.png` });
    const ready = () => page.locator('#connection-indicator[data-ready="true"]').waitFor();
    const grid = async () => (await page.locator('#dimensions').textContent())!.split('×').map(Number);
    const smaller = page.getByRole('button', { name: '터미널 글꼴 줄이기' });
    const larger = page.getByRole('button', { name: '터미널 글꼴 키우기' });
    const size = page.locator('#font-size');
    await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { start, showStartupError } from '/src/main.ts';
      class RecordingTransport extends FakeTransport {
        attach(...args) {
          const stream = super.attach(...args);
          stream.resize = (cols, rows) => window.terminalResizes.push([cols, rows]);
          return stream;
        }
      }
      window.terminalResizes = [];
      for (const id of ['workbench', 'pane-toggle', 'demo-badge']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(new RecordingTransport(), { demo: true }).catch(showStartupError);` }));
    try {
      await page.goto(origin);
      await ready();
      await settle(page);
      const initial = await grid();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), viewport.width);
      assert.equal(await size.textContent(), '15 px');
      if (!touch) {
        await checkKeybarControls(page, ready, grid, touch);
        assert.deepEqual(errors, []);
        continue;
      }
      await capture('default');
      await openSettings(page);
      await larger.focus();
      for (let i = 0; i < 4; i++) await larger.press('Enter');
      assert.equal(await size.textContent(), '19 px');
      assert.ok((await grid()).every((value, axis) => value < initial[axis]));
      await capture('font-controls');
      await closeSettings(page);
      await capture('larger');
      await openSettings(page);
      for (let i = 0; i < 7; i++) await smaller.press('Space');
      assert.equal(await size.textContent(), '12 px');
      assert.ok((await grid()).every((value, axis) => value > initial[axis]));
      await closeSettings(page);
      await capture('smaller');
      await openSettings(page);
      for (let i = 0; i < 3; i++) await larger.press('Enter');
      await closeSettings(page);
      assert.deepEqual(await grid(), initial);
      await checkKeybarControls(page, ready, grid, touch);
      if (viewport.width === 390) {
        await checkPinch(page, grid);
        await openSettings(page);
        assert.equal(await size.textContent(), '17 px');
        await smaller.press('Enter');
        assert.equal(await size.textContent(), '16 px');
        await closeSettings(page);
        await page.reload();
        await ready();
        assert.equal(await size.textContent(), '16 px');
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  }
  console.log('Terminal controls: keyboard font adjustments, saved preferences, key-bar focus and rows, touch preview and one final resize');
}
