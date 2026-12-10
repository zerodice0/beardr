import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { Browser, Page } from 'playwright';

declare global {
  interface Window {
    keyboardViewport: EventTarget & { height: number; offsetTop: number; scale: number };
    keyboardResizes: number[][];
  }
}

const evidence = fileURLToPath(new URL('../../spike/output/keyboard-viewport/', import.meta.url));
const phone = { width: 390, height: 844 };

function setVisualViewport(page: Page, height: number, offsetTop = 0, scale = 1) {
  return page.evaluate(({ height, offsetTop, scale }) => {
    const viewport = window.keyboardViewport;
    const offsetOnly = viewport.height === height && viewport.scale === scale;
    Object.assign(viewport, { height, offsetTop, scale });
    viewport.dispatchEvent(new Event(offsetOnly ? 'scroll' : 'resize'));
  }, { height, offsetTop, scale });
}

export async function checkKeyboardViewport(browser: Browser, origin: string) {
  await mkdir(evidence, { recursive: true });
  for (const visualOnly of [false, true]) {
    const page = await browser.newPage({ viewport: phone, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    try {
      if (visualOnly) {
        await page.addInitScript(height => {
          window.keyboardViewport = Object.assign(new EventTarget(), { height, offsetTop: 0, scale: 1 });
          Object.defineProperty(window, 'visualViewport', { value: window.keyboardViewport });
        }, phone.height);
      } else {
        await page.addInitScript(() => {
          window.addEventListener('resize', () => {
            document.documentElement.dataset.keyboardLayoutHeight = String(window.innerHeight);
          });
        });
      }
      await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
        import { FakeTransport } from '/src/fake-transport.ts';
        import { start, showStartupError } from '/src/main.ts';
        class RecordingTransport extends FakeTransport {
          attach(_host, _terminal, _cols, rows) {
            const lines = Array.from({ length: rows - 1 }, (_, i) => '작업 로그 ' + (i + 1));
            const text = lines.join('\\r\\n') + '\\r\\nbeardr $ echo hello';
            const data = new TextEncoder().encode(text);
            return {
              output: (async function* () { yield { data, offset: data.length }; })(),
              inputReady: Promise.resolve(true), ended: new Promise(() => {}),
              resize: (cols, rows) => window.keyboardResizes.push([cols, rows]),
              close() {}, ack() {}, async write() {}, async sendKeys() {},
            };
          }
        }
        window.keyboardResizes = [];
        for (const id of ['workbench', 'pane-toggle', 'demo-badge']) document.getElementById(id).hidden = false;
        document.getElementById('access-screen').hidden = true;
        start(new RecordingTransport(), { demo: true }).catch(showStartupError);` }));
      await page.clock.install();
      await page.goto(origin);
      await page.locator('#connection-indicator[data-ready="true"]').waitFor();
      assert.match((await page.locator('meta[name="viewport"]').getAttribute('content'))!, /interactive-widget=resizes-content/);
      const grid = async () => (await page.locator('#dimensions').textContent())!.split('×').map(Number);
      const resizes = () => page.evaluate(() => window.keyboardResizes);
      const input = page.locator('#terminal textarea');
      const canvas = page.locator('#terminal canvas');
      const deck = page.locator('.key-deck');
      // Check the actual canvas cursor in the last row, not just the DOM container's size.
      async function cursorInLastRow(rows: number) {
        const rowBounds = await canvas.evaluate((el: HTMLCanvasElement, rows) => {
          const rowHeight = Math.floor(el.height / rows);
          const y = rowHeight * (rows - 1);
          const pixels = el.getContext('2d')!.getImageData(0, y, el.width, rowHeight).data;
          for (let i = 0; i < pixels.length; i += 4) {
            if (pixels[i] === 145 && pixels[i + 1] === 221 && pixels[i + 2] === 203 && pixels[i + 3] === 255) {
              return el.getBoundingClientRect().bottom;
            }
          }
          return null;
        }, rows);
        assert.notEqual(rowBounds, null, 'cursor must be painted in the bottom row next to the prompt');
        return rowBounds!;
      }

      await page.clock.pauseAt(new Date(Date.now() + 5000));
      // Playwright's mocked animation clock advances in 16 ms frames.
      const advanceFrames = (frames: number) => page.clock.runFor(frames * 16);
      const initialGrid = await grid();
      await page.evaluate(() => { window.keyboardResizes.length = 0; });
      assert.ok(await cursorInLastRow(initialGrid[1]) <= phone.height);
      if (visualOnly) {
        await page.screenshot({ path: `${evidence}390x844-closed.png` });
        await setVisualViewport(page, 440, 0, 1.5);
        await advanceFrames(3);
        assert.deepEqual(await grid(), initialGrid, 'page zoom must not be mistaken for the keyboard');
        await setVisualViewport(page, phone.height);
      }
      await page.getByRole('button', { name: '키보드 열기', exact: true }).tap();
      assert.equal(await input.getAttribute('inputmode'), 'text');
      async function resize(height: number) {
        if (visualOnly) return setVisualViewport(page, height);
        // setViewportSize updates layout before Chromium delivers the native resize event.
        // Don't advance the animation clock until the app can observe this height.
        await page.setViewportSize({ ...phone, height });
        await page.locator(`html[data-keyboard-layout-height="${height}"]`).waitFor({ state: 'attached', timeout: 5000 });
      }
      async function animateEveryFrame(heights: number[]) {
        const before = await grid();
        const sentBefore = await resizes();
        for (const height of heights) {
          await resize(height);
          await advanceFrames(1);
          const bottom = (await deck.boundingBox())!;
          assert.ok(Math.abs(bottom.y + bottom.height - height) <= 1, 'key bar follows the visible bottom edge');
          // A new height before the second frame cancels the fit scheduled for the old height.
          assert.deepEqual(await grid(), before, `no fit during ${visualOnly ? 'visual' : 'layout'} animation at ${height}px`);
          assert.deepEqual(await resizes(), sentBefore, `no PTY resize during the animation at ${height}px`);
        }
        await advanceFrames(1);
        const settled = await grid();
        assert.deepEqual(await resizes(), [...sentBefore, settled], 'send the final grid once after a stable frame');
        await advanceFrames(3);
        assert.deepEqual(await resizes(), [...sentBefore, settled], 'do not send again at the same height');
      }
      await animateEveryFrame([746, 640, 563, 514]);
      const opened = await grid();
      assert.equal(opened[0], initialGrid[0]);
      assert.ok(opened[1] < initialGrid[1]);
      assert.deepEqual(await resizes(), [opened]);
      assert.ok(await cursorInLastRow(opened[1]) <= (await deck.boundingBox())!.y);
      assert.equal(await input.evaluate(el => document.activeElement === el), true);
      assert.equal(await page.getByRole('button', { name: '키 바 접기' }).getAttribute('aria-expanded'), 'true');
      if (visualOnly) {
        await setVisualViewport(page, 514, 16);
        await advanceFrames(3);
        assert.equal((await page.locator('#workbench').boundingBox())!.y, 16);
        assert.deepEqual(await resizes(), [opened], 'viewport pan alone must not resize the PTY');
        await setVisualViewport(page, 514);
        await page.evaluate(() => {
          const keyboard = document.createElement('div');
          keyboard.id = 'simulated-keyboard';
          keyboard.textContent = '화면 키보드 영역 (모의)';
          keyboard.style.cssText = 'position:fixed;inset:514px 0 0;display:grid;place-items:center;background:#26323c;color:#e6eee9;pointer-events:none';
          document.body.append(keyboard);
        });
        await page.screenshot({ path: `${evidence}390x844-open.png` });
        await page.locator('#simulated-keyboard').evaluate(el => el.remove());
      }
      const collapse = deck.getByRole('button', { name: '키 바 접기' });
      const expand = deck.getByRole('button', { name: '키 바 펼치기' });
      const collapseBox = (await collapse.boundingBox())!;
      await page.touchscreen.tap(collapseBox.x + collapseBox.width / 2, collapseBox.y + collapseBox.height / 2);
      await page.clock.runFor(64);
      assert.equal(await input.evaluate(el => document.activeElement === el), true);
      const expandBox = (await expand.boundingBox())!;
      assert.equal((await deck.boundingBox())!.height, 0, 'collapsed deck does not reserve space');
      assert.ok(expandBox.width >= 44 && expandBox.height >= 44, 'expand has a 44 px touch target');
      assert.equal(expandBox.y + expandBox.height, 514, 'collapsed handle stays above the screen keyboard');
      const collapsed = await grid();
      assert.equal(collapsed[0], opened[0]);
      assert.ok(collapsed[1] > opened[1]);
      await page.touchscreen.tap(expandBox.x + expandBox.width / 2, expandBox.y + expandBox.height / 2);
      await page.clock.runFor(64);
      assert.equal(await input.evaluate(el => document.activeElement === el), true);
      assert.deepEqual(await grid(), opened);
      assert.deepEqual(await resizes(), [opened, collapsed, opened]);

      await animateEveryFrame([588, 680, 796, phone.height]);
      assert.deepEqual(await grid(), initialGrid);
      assert.deepEqual(await resizes(), [opened, collapsed, opened, initialGrid]);
      assert.ok(await cursorInLastRow(initialGrid[1]) <= (await deck.boundingBox())!.y);
      assert.equal(await input.getAttribute('inputmode'), 'none', 'Restoring the viewport clears the soft keyboard mode');
      assert.equal(await input.evaluate(el => document.activeElement === el), true);

      // Unlike the animation, these two heights arrive more than a stability window apart.
      const sentBeforeSlowResize = await resizes();
      await resize(680);
      await advanceFrames(3);
      const intermediateGrid = await grid();
      assert.ok(intermediateGrid[1] < initialGrid[1]);
      const intermediateSends = (await resizes()).slice(sentBeforeSlowResize.length);
      assert.ok(intermediateSends.length <= 1, 'at most one send for an intermediate height that had time to settle');
      if (intermediateSends.length) assert.deepEqual(intermediateSends[0], intermediateGrid);
      await resize(phone.height);
      await advanceFrames(3);
      assert.deepEqual(await grid(), initialGrid);
      assert.deepEqual(await resizes(), [...sentBeforeSlowResize, ...intermediateSends, initialGrid],
        'the final height is the last one sent even if an intermediate height settled');
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  }
  console.log('Keyboard viewport: layout and visual resize, visible cursor, stable frames and spaced PTY resizes');
}
