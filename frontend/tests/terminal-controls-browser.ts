import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { Browser, Page } from 'playwright';

declare global { interface Window { terminalResizes: number[][] } }
const evidence = fileURLToPath(new URL('../../spike/output/terminal-controls/', import.meta.url));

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

export async function checkTerminalControls(browser: Browser, origin: string) {
  await mkdir(evidence, { recursive: true });
  for (const viewport of [{ width: 390, height: 844 }, { width: 882, height: 1104 }]) {
    const page = await browser.newPage({ viewport, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    const capture = (name: string) => page.screenshot({ path: `${evidence}${viewport.width}x${viewport.height}-${name}.png` });
    const ready = () => page.getByText('재생 중', { exact: true }).waitFor();
    const grid = async () => (await page.locator('#dimensions').textContent())!.split('×').map(Number);
    const chooser = page.getByRole('button', { name: 'pane 목록' });
    const smaller = page.getByRole('button', { name: '터미널 글꼴 줄이기' });
    const larger = page.getByRole('button', { name: '터미널 글꼴 키우기' });
    const size = page.locator('#font-size');
    const terminalInput = page.locator('#terminal textarea');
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
      await capture('default');
      await chooser.tap();
      await larger.focus();
      for (let i = 0; i < 4; i++) await larger.press('Enter');
      assert.equal(await size.textContent(), '19 px');
      assert.ok((await grid()).every((value, axis) => value < initial[axis]));
      await capture('font-controls');
      await chooser.tap();
      await capture('larger');
      await chooser.tap();
      for (let i = 0; i < 7; i++) await smaller.press('Space');
      assert.equal(await size.textContent(), '12 px');
      assert.ok((await grid()).every((value, axis) => value > initial[axis]));
      await chooser.tap();
      await capture('smaller');
      await chooser.tap();
      for (let i = 0; i < 3; i++) await larger.press('Enter');
      await chooser.tap();
      assert.deepEqual(await grid(), initial);
      await terminalInput.focus();
      await page.getByRole('button', { name: '키 바 접기' }).tap();
      await settle(page);
      assert.equal(await terminalInput.evaluate(el => document.activeElement === el), true);
      assert.equal(await page.locator('#key-strip').isVisible(), false);
      assert.equal(await page.getByRole('button', { name: '키 바 펼치기' }).getAttribute('aria-expanded'), 'false');
      const collapsedGrid = await grid();
      assert.equal(collapsedGrid[0], initial[0]);
      assert.ok(collapsedGrid[1] > initial[1]);
      await capture('keybar-collapsed');

      await page.reload();
      await ready();
      assert.deepEqual(await grid(), collapsedGrid);
      assert.equal(await size.textContent(), '15 px');
      assert.equal(await page.locator('#key-strip').isVisible(), false);
      const expand = page.getByRole('button', { name: '키 바 펼치기' });
      await expand.focus();
      await expand.press('Enter');
      await settle(page);
      assert.equal(await page.getByRole('button', { name: '키 바 접기' }).getAttribute('aria-expanded'), 'true');
      assert.deepEqual(await grid(), initial);
      if (viewport.width === 390) {
        await checkPinch(page, grid);
        await chooser.tap();
        assert.equal(await size.textContent(), '17 px');
        await smaller.press('Enter');
        assert.equal(await size.textContent(), '16 px');
        await page.reload();
        await ready();
        assert.equal(await size.textContent(), '16 px');
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  }
  console.log('Terminal controls: keyboard font adjustments, saved preferences, key-bar focus and rows, touch preview and one final resize');
}
