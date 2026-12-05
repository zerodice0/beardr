import assert from 'node:assert/strict';
import type { Browser } from 'playwright';
import type { DemoInput } from '../src/fake-transport.ts';
import type { TerminalScroll } from '../src/transport.ts';

declare global {
  interface Window {
    keyboardFixture: {
      ready: (allowed: boolean) => void; write: (data: string) => void; end: () => void; historyOffset: number;
      inputs: DemoInput[]; scrolls: TerminalScroll[];
    };
  }
}

export async function checkKeyboardOpen(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { start, showStartupError } from '/src/main.ts';
      class KeyboardTransport extends FakeTransport {
        attach() {
          let controller, offset = 0;
          const inputs = [], scrolls = [];
          const keyboardFixture = window.keyboardFixture = {
            inputs, scrolls, historyOffset: 0,
            write(text, snapshotRole) {
              const data = new TextEncoder().encode(text);
              controller.enqueue({ data, offset: offset += data.byteLength, snapshotRole });
            },
          };
          const inputReady = new Promise(resolve => { keyboardFixture.ready = resolve; });
          const ended = new Promise(resolve => { keyboardFixture.end = () => resolve({ kind: 'normal' }); });
          const output = new ReadableStream({ start(value) { controller = value; } });
          keyboardFixture.write('\\x1b[2J\\x1b[5;10H\\x1b[?25h', 'observer');
          return { output, inputReady, ended, close: () => controller.close(), resize() {}, ack() {},
            async write(data) { inputs.push({ kind: 'raw', data }); },
            async sendKeys(keys) { inputs.push({ kind: 'logical', keys }); },
            async scroll(request) {
              scrolls.push(request);
              if (request.action === 'bottom') keyboardFixture.historyOffset = 0;
              return keyboardFixture.historyOffset;
            },
          };
        }
      }
      for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(new KeyboardTransport()).catch(showStartupError);` }));
    const canvas = page.locator('#terminal canvas');
    const editor = page.locator('#terminal textarea');
    const open = page.getByRole('button', { name: '키보드 열기', exact: true });
    const toggle = page.locator('#toggle-keybar');
    const bottom = page.locator('#terminal-bottom');
    const ready = () => page.locator('#connection-indicator[data-ready="true"]').waitFor();
    const settle = () => page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    const position = (col: number, row: number) => canvas.evaluate((element, [col, row]) => {
      const [cols, rows] = document.getElementById('dimensions')!.textContent!.split('×').map(Number);
      const { left, top, width, height } = element.getBoundingClientRect();
      return { x: left + (col - 0.5) * width / cols, y: top + (row - 0.5) * height / rows };
    }, [col, row]);
    const tap = async (col: number, row: number) => {
      const { x, y } = await position(col, row);
      await page.touchscreen.tap(x, y);
    };
    const noEditor = async (reason: string) => assert.equal(await page.evaluate(() => {
      const active = document.activeElement;
      return active instanceof HTMLElement && (active.isContentEditable || active.matches('textarea, input'));
    }), false, reason);
    const editorFocused = async () => assert.equal(await editor.evaluate(el => document.activeElement === el), true);
    const inputs = () => page.evaluate(() => window.keyboardFixture.inputs);

    await page.goto(origin);
    await page.getByText('보기 중 · 입력권 대기', { exact: true }).waitFor();
    await page.evaluate(() => window.keyboardFixture.ready(false));
    assert.equal(await open.isDisabled(), true);
    await open.tap({ force: true });
    await tap(10, 5);
    await noEditor('Both routes must stay closed in an observer pane');
    assert.deepEqual(await inputs(), []);

    await page.reload();
    await canvas.waitFor();
    await page.evaluate(() => window.keyboardFixture.ready(true));
    await ready();
    await noEditor('A writable attach does not open the keyboard automatically');
    await tap(19, 5);
    await tap(10, 9);
    await noEditor('Other cells on the cursor row and column must stay closed');
    await page.locator('#keybar').getByRole('button', { name: 'Esc', exact: true }).tap();
    await noEditor('A normal key bar action should send a key without focusing the editor');
    await page.waitForFunction(() => window.keyboardFixture.inputs.length === 1);

    const start = await position(10, 5);
    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', points: { x: number; y: number }[]) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map((point, id) => ({ ...point, id })) });
    await page.evaluate(() => { window.keyboardFixture.historyOffset = 3; });
    await touch('touchStart', [start]);
    await touch('touchMove', [{ x: start.x, y: start.y + 100 }]);
    await touch('touchMove', [start]);
    await touch('touchEnd', []);
    await noEditor('A drag returning to the cursor cannot count as a tap');
    await bottom.waitFor();
    await tap(10, 5);
    await noEditor('A host scrollback view cannot use a stale VT cursor as a keyboard target');
    await bottom.tap();
    await bottom.waitFor({ state: 'hidden' });
    await noEditor('The scroll-to-live touch action should not focus the editor');
    await touch('touchStart', [start]);
    const second = { x: start.x + 80, y: start.y + 30 };
    await touch('touchStart', [start, second]);
    await touch('touchMove', [start, { ...second, x: second.x + 20 }]);
    await touch('touchEnd', []);
    await noEditor('A pinch starting at the cursor cannot open the keyboard');
    await touch('touchStart', [await position(10, 5)]);
    await page.waitForTimeout(650);
    await touch('touchEnd', []);
    await noEditor('Holding on the cursor cannot open the keyboard');

    // The cursor still fits the grid but is clipped from the actual canvas surface.
    const edge = await position(10, 5);
    await canvas.evaluate((element, y) => { element.style.clipPath = `inset(${y - element.getBoundingClientRect().top + 2}px 0 0)`; }, edge.y);
    await page.touchscreen.tap(edge.x, edge.y + 5);
    await noEditor('A clipped cursor cannot open the keyboard even if its touch padding is visible');
    await canvas.evaluate(element => { element.style.clipPath = ''; });

    await toggle.tap();
    assert.equal(await open.isVisible(), false);
    await tap(10, 5);
    await editorFocused();
    await cdp.send('Input.imeSetComposition', { text: '한', selectionStart: 1, selectionEnd: 1 });
    const preedit = page.locator('.ghostty-composition-view');
    await preedit.waitFor();
    assert.equal(await preedit.textContent(), '한');
    const beforeTap = await inputs();
    await tap(19, 5);
    await editorFocused();
    assert.equal(await preedit.textContent(), '한');
    assert.deepEqual(await inputs(), beforeTap, 'A body tap must not send or discard an in-progress composition');
    await cdp.send('Input.insertText', { text: '한글' });
    await preedit.waitFor({ state: 'hidden' });
    await page.waitForFunction(() => window.keyboardFixture.inputs.some(input => input.kind === 'raw' && input.data === '한글'));
    assert.deepEqual((await inputs()).slice(beforeTap.length), [{ kind: 'raw', data: '한글' }]);

    await editor.blur();
    await page.evaluate(() => window.keyboardFixture.write('\x1b[6;12H\x1b[?25l'));
    await settle();
    await tap(10, 5);
    await tap(12, 6);
    await noEditor('Neither the old cursor cell nor a hidden cursor cell is a target');
    await toggle.tap();
    await open.tap();
    await editorFocused();
    await cdp.send('Input.insertText', { text: '버튼' });
    await page.waitForFunction(() => window.keyboardFixture.inputs.some(input => input.kind === 'raw' && input.data === '버튼'));

    await editor.blur();
    await page.evaluate(() => window.keyboardFixture.write('\x1b[?25h'));
    await settle();
    await tap(10, 5);
    await noEditor('Moving the cursor must remove the old hit target');
    await tap(12, 6);
    await editorFocused();
    await editor.blur();
    await page.evaluate(() => window.keyboardFixture.end());
    await open.locator('xpath=self::*[@disabled]').waitFor();
    await tap(12, 6);
    await noEditor('An ended stream cannot open the keyboard');
    console.log('Mobile keyboard triggers: button and visible cursor, observer and disconnected gating, gestures, ordered native-editor IME commit');
  } finally {
    await cdp.detach();
    await page.close();
  }
}
