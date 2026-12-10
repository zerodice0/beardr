import assert from 'node:assert/strict';
import type { Browser, Page } from 'playwright';
import type { DemoInput } from '../src/fake-transport.ts';
import type { TerminalScroll } from '../src/transport.ts';

declare global {
  interface Window {
    keyboardFixture: {
      ready: (allowed: boolean) => void; write: (data: string, snapshotRole?: 'observer' | 'writer') => void;
      end: () => void; historyOffset: number; positionReplies: number; holdPosition?: Promise<void>; releasePosition?: () => void;
      inputs: DemoInput[]; scrolls: TerminalScroll[]; closed: boolean; holdRelease?: Promise<void>;
    };
    keyboardFixtureAgent?: 'pi';
    openedTerminalLinks: unknown[][];
    allowTerminalPopup: boolean;
    terminalKeyboardViewport: EventTarget & { height: number; width: number; offsetTop: number; scale: number };
  }
}

async function setupFixture(page: Page, agent?: 'pi', initialRole: 'observer' | 'writer' = 'observer', mouseTest = false) {
  await page.addInitScript(() => {
    window.openedTerminalLinks = [];
    const open = window.open.bind(window);
    window.open = (...args) => {
      window.openedTerminalLinks.push(args);
      return window.allowTerminalPopup ? open(...args) : null;
    };
  });
  await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { start, showStartupError } from '/src/main.ts';
      window.keyboardFixtureAgent = ${JSON.stringify(agent) ?? 'undefined'};
      class KeyboardTransport extends FakeTransport {
        async listPanes() {
          return (await super.listPanes()).map(pane => ({ ...pane, agent: window.keyboardFixtureAgent,
            label: ${mouseTest} ? pane.label : window.keyboardFixtureAgent ? 'Fixture pi' : 'Fixture shell' }));
        }
        attach() {
          let controller, offset = 0;
          const inputs = [], scrolls = [];
          const keyboardFixture = window.keyboardFixture = {
            inputs, scrolls, historyOffset: 0, positionReplies: 0, closed: false,
            write(text, snapshotRole) {
              const data = new TextEncoder().encode(text);
              controller.enqueue({ data, offset: offset += data.byteLength, snapshotRole });
            },
          };
          if (${mouseTest}) keyboardFixture.holdPosition = new Promise(resolve => { keyboardFixture.releasePosition = resolve; });
          const inputReady = new Promise(resolve => { keyboardFixture.ready = resolve; });
          const ended = new Promise(resolve => { keyboardFixture.end = () => {
            if (keyboardFixture.closed) return;
            keyboardFixture.closed = true;
            resolve({ kind: 'normal' });
            controller.close();
          }; });
          const output = new ReadableStream({ start(value) { controller = value; } });
          keyboardFixture.write('\\x1b[2J\\x1b[5;10H\\x1b[?25h', '${initialRole}');
          return { output, inputReady, ended, close: keyboardFixture.end, resize() {}, ack() {},
            async write(data) {
              if (keyboardFixture.holdRelease && data.endsWith('m')) await keyboardFixture.holdRelease;
              if (keyboardFixture.closed) throw new Error('stream closed');
              inputs.push({ kind: 'raw', data });
            },
            async sendKeys(keys) { inputs.push({ kind: 'logical', keys }); },
            async scroll(request) {
              scrolls.push(request);
              if (request.action === 'position') {
                await keyboardFixture.holdPosition;
                keyboardFixture.positionReplies++;
              }
              if (request.action === 'bottom') keyboardFixture.historyOffset = 0;
              return keyboardFixture.historyOffset;
            },
          };
        }
      }
      for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(new KeyboardTransport()).catch(showStartupError);` }));
}

async function mockKeyboardViewport(page: Page) {
  await page.addInitScript(() => {
    window.terminalKeyboardViewport = Object.assign(new EventTarget(), { height: 844, width: 390, offsetTop: 0, scale: 1 });
    Object.defineProperty(window, 'visualViewport', { value: window.terminalKeyboardViewport });
  });
  return (height: number, width?: number) => page.evaluate(({ height, width }) => {
    const viewport = window.terminalKeyboardViewport;
    viewport.height = height;
    if (width !== undefined) viewport.width = width;
    viewport.dispatchEvent(new Event('resize'));
  }, { height, width });
}

const oscUrl = 'https://osc.test/go';
const autoUrl = 'http://auto.test/m';
const openArgs = (url: string) => [url, '_blank', 'noopener,noreferrer'];
const openedLinks = (page: Page) => page.evaluate(() => window.openedTerminalLinks);
const linkText = (url: string, label: string) => `\x1b]8;;${url}\x07${label}\x1b]8;;\x07`;

function cellPosition(page: Page, col: number, row: number) {
  return page.locator('#terminal canvas').evaluate((element, [col, row]) => {
    const [cols, rows] = document.getElementById('dimensions')!.textContent!.split('×').map(Number);
    const { left, top, width, height } = element.getBoundingClientRect();
    return { x: left + (col - 0.5) * width / cols, y: top + (row - 0.5) * height / rows };
  }, [col, row]);
}

export async function checkTouchMouseMode(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    await setupFixture(page, undefined, 'writer', true);
    const canvas = page.locator('#terminal canvas');
    const pad = page.getByRole('button', { name: '방향키', exact: true });
    const on = page.getByRole('button', { name: '마우스 모드 켜기', exact: true });
    const off = page.getByRole('button', { name: '마우스 모드 끄기', exact: true });
    const panel = page.locator('#direction-pad');
    const bottom = page.locator('#terminal-bottom');
    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd' | 'touchCancel', points: { x: number; y: number }[] = []) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map((point, id) => ({ ...point, id })) });
    const inputs = () => page.evaluate(() => window.keyboardFixture.inputs);
    const wheels = () => page.evaluate(() => window.keyboardFixture.scrolls.filter(scroll => scroll.action === 'wheel').length);
    const ready = () => page.locator('#connection-indicator[data-ready="true"]').waitFor();
    const reports = (from: number) => inputs().then(inputs => inputs.slice(from).map(input => input.kind === 'raw' && input.data));
    const drag = async (from: { x: number; y: number }, to: { x: number; y: number }) => {
      await touch('touchStart', [from]);
      await touch('touchMove', [to]);
      await touch('touchEnd');
    };

    await page.goto(origin);
    await canvas.waitFor();
    await page.evaluate(() => window.keyboardFixture.ready(true));
    await ready();
    await page.waitForFunction(() => window.keyboardFixture.scrolls.some(request => request.action === 'position'));
    await pad.press('Space');
    await on.press('Enter');
    await panel.waitFor({ state: 'hidden' });
    await off.waitFor();
    assert.equal(await off.evaluate(button => document.activeElement === button), true);
    assert.equal(await off.locator('svg[aria-hidden="true"]').count(), 1);
    const keybarToggle = page.locator('#toggle-keybar');
    await keybarToggle.tap();
    await off.waitFor({ state: 'hidden' });
    await keybarToggle.tap();
    await off.waitFor();
    const offBox = await off.boundingBox();
    assert.ok(offBox);
    const offX = offBox.x + offBox.width / 2, offY = offBox.y + offBox.height / 2;
    await drag({ x: offX, y: offY }, { x: offX, y: offY - 45 });
    assert.equal(await off.isVisible(), true, 'A swipe must not disable mouse mode or send an arrow');
    const start = await cellPosition(page, 10, 5);
    const end = await cellPosition(page, 19, 10);
    await page.touchscreen.tap(start.x, start.y);
    await drag(start, end);
    assert.deepEqual(await inputs(), [], 'An unconfirmed viewport must not send clicks or drags');
    await page.evaluate(() => {
      window.keyboardFixture.historyOffset = 3;
      window.keyboardFixture.releasePosition?.();
    });
    await bottom.waitFor();
    const beforeScroll = await wheels();
    await drag(start, end);
    assert.ok(await wheels() > beforeScroll, 'Dragging in scrollback still sends wheel input');
    assert.deepEqual(await inputs(), [], 'A host scrollback view must not send a pointer report');
    await bottom.tap();
    await bottom.waitFor({ state: 'hidden' });

    const open = page.getByRole('button', { name: '키보드 열기', exact: true });
    await open.tap();
    await cdp.send('Input.imeSetComposition', { text: '값', selectionStart: 1, selectionEnd: 1 });
    const preedit = page.locator('.ghostty-composition-view');
    await preedit.waitFor();
    const beforeDrag = (await inputs()).length;
    const liveWheels = await wheels();
    await touch('touchStart', [start]);
    await touch('touchMove', [{ ...start, x: start.x + 3 }]);
    assert.deepEqual(await reports(beforeDrag), [], 'Movement below the drag threshold does not press');
    await touch('touchMove', [end]);
    await touch('touchMove', [{ ...end, x: end.x + 1 }]);
    await touch('touchMove', [{ x: 0, y: end.y }]);
    await touch('touchEnd');
    assert.deepEqual(await reports(beforeDrag), ['값', '\x1b[<0;10;5M', '\x1b[<32;19;10M', '\x1b[<32;1;10M', '\x1b[<0;1;10m']);
    await preedit.waitFor({ state: 'hidden' });

    const beforeCancel = (await inputs()).length;
    await touch('touchStart', [start]);
    await touch('touchCancel');
    assert.deepEqual(await reports(beforeCancel), [], 'Cancellation before a press does not send a release');
    await touch('touchStart', [start]);
    await touch('touchMove', [end]);
    await touch('touchCancel');
    assert.deepEqual(await reports(beforeCancel), ['\x1b[<0;10;5M', '\x1b[<32;19;10M', '\x1b[<0;19;10m']);
    const beforePinch = (await inputs()).length;
    const second = { x: end.x + 60, y: end.y + 50 };
    await touch('touchStart', [start]);
    await touch('touchMove', [end]);
    await touch('touchStart', [end, second]);
    assert.deepEqual(await reports(beforePinch), ['\x1b[<0;10;5M', '\x1b[<32;19;10M', '\x1b[<0;19;10m']);
    await touch('touchMove', [end, { ...second, x: second.x + 20 }]);
    await touch('touchEnd');
    assert.equal((await inputs()).length, beforePinch + 3, 'Pinch ownership cannot produce a second release');

    await page.evaluate(() => window.keyboardFixture.write('\x1b[5;10Hword\x1b[5;10H'));
    const heldStart = await cellPosition(page, 10, 5);
    const heldEnd = await cellPosition(page, 19, 10);
    const beforeHold = (await inputs()).length;
    await touch('touchStart', [heldStart]);
    await page.waitForTimeout(600);
    assert.equal(await page.locator('.terminal-touch-highlight:visible').count(), 0);
    await touch('touchMove', [heldEnd]);
    await touch('touchEnd');
    assert.deepEqual(await reports(beforeHold), ['\x1b[<0;10;5M', '\x1b[<32;19;10M', '\x1b[<0;19;10m']);
    await page.touchscreen.tap(heldStart.x, heldStart.y);
    assert.equal((await reports(beforeHold)).at(-1), '\x1b[<0;10;5M\x1b[<0;10;5m');
    assert.equal(await wheels(), liveWheels, 'Mouse gestures must not generate wheel or inertia');

    const oldStream = await page.evaluateHandle(() => window.keyboardFixture);
    const beforeSwitch = (await inputs()).length;
    await touch('touchStart', [heldStart]);
    await touch('touchMove', [heldEnd]);
    await oldStream.evaluate(old => {
      let accept: () => void;
      old.holdRelease = new Promise<void>(resolve => { accept = resolve; });
      new MutationObserver((_changes, observer) => {
        if (old === window.keyboardFixture) return;
        observer.disconnect();
        accept();
      }).observe(document.querySelector('#terminal')!, { childList: true, subtree: true });
    });
    await page.locator('#pane-chips').getByRole('button', { name: /셸$/u }).evaluate((button: HTMLButtonElement) => button.click());
    await touch('touchEnd');
    await page.locator('#terminal textarea[aria-label="셸 터미널 입력"]').waitFor();
    await page.waitForFunction(old => old.closed, oldStream);
    assert.deepEqual(await oldStream.evaluate((old, from) => old.inputs.slice(from).map(input => input.kind === 'raw' && input.data), beforeSwitch),
      ['\u001b[<0;10;5M', '\u001b[<32;19;10M', '\u001b[<0;19;10m'], 'Switching panes must release the last drag cell on the old stream before closing it');
    await oldStream.dispose();
    await off.waitFor();
    await panel.waitFor({ state: 'hidden' });
    const otherStart = await cellPosition(page, 10, 5);
    const otherEnd = await cellPosition(page, 19, 10);
    await drag(otherStart, otherEnd);
    assert.deepEqual(await inputs(), [], 'The mode persists across panes, but not the old pane’s input rights');
    await page.evaluate(() => {
      window.keyboardFixture.write('', 'observer');
      window.keyboardFixture.ready(false);
    });
    await page.getByText('보기 중 · 입력권 대기', { exact: true }).waitFor();
    await drag(otherStart, otherEnd);
    assert.deepEqual(await inputs(), [], 'An observer must not report mouse drags');
    await off.tap();
    await pad.waitFor();
    await panel.waitFor({ state: 'hidden' });
    await page.locator('#connection-action').tap();
    await page.evaluate(() => {
      window.keyboardFixture.ready(true);
      window.keyboardFixture.releasePosition?.();
    });
    await ready();
    await pad.tap();
    await on.tap();
    await off.waitFor();
    // Input rights do not confirm the host viewport is at the live bottom.
    await page.waitForFunction(() => window.keyboardFixture.positionReplies > 0);
    await touch('touchStart', [await cellPosition(page, 10, 5)]);
    await touch('touchMove', [await cellPosition(page, 19, 10)]);
    await page.waitForFunction(() => window.keyboardFixture.inputs.length === 2);
    const disconnected = await page.evaluateHandle(() => window.keyboardFixture);
    await disconnected.evaluate(old => old.end());
    await page.getByText('연결 종료', { exact: true }).waitFor();
    await page.locator('#connection-action').evaluate((button: HTMLButtonElement) => button.click());
    await touch('touchEnd');
    assert.equal(await disconnected.evaluate(old => old.inputs.length), 2, 'A disconnected stream cannot accept a release');
    await disconnected.dispose();
    assert.deepEqual(await inputs(), [], 'Reconnecting must not send the old drag release to the new stream');
    await off.tap();
    await pad.waitFor();
    await panel.waitFor({ state: 'hidden' });
    await page.evaluate(() => window.keyboardFixture.ready(true));
    await ready();
    await pad.tap();
    await on.tap();
    await off.waitFor();
    await page.reload();
    await pad.waitFor();
    console.log('Touch mouse mode: SGR drag, IME, clamping, cancel and pinch release, old-stream release, reconnect and disconnected toggle');
  } finally {
    await cdp.detach();
    await page.close();
  }
}

export async function checkKeyboardOpen(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    const setKeyboardViewport = await mockKeyboardViewport(page);
    await setupFixture(page, undefined, 'writer');
    const canvas = page.locator('#terminal canvas');
    const editor = page.locator('#terminal textarea');
    const open = page.getByRole('button', { name: '키보드 열기', exact: true });
    const toggle = page.locator('#toggle-keybar');
    const bottom = page.locator('#terminal-bottom');
    const ready = () => page.locator('#connection-indicator[data-ready="true"]').waitFor();
    const settle = () => page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    const position = (col: number, row: number) => cellPosition(page, col, row);
    const tap = async (col: number, row: number) => {
      const { x, y } = await position(col, row);
      await page.touchscreen.tap(x, y);
    };
    const noEditor = async (reason: string) => assert.equal(await page.evaluate(() => {
      const active = document.activeElement;
      return active instanceof HTMLElement && (active.isContentEditable || active.matches('textarea, input'));
    }), false, reason);
    const mode = () => editor.getAttribute('inputmode');
    const keyboardEnabled = async (reason = 'The keyboard must be enabled and focused') => assert.deepEqual(
      await editor.evaluate(el => [el.getAttribute('inputmode'), document.activeElement === el]), ['text', true], reason);
    const keyboardSuppressed = async (reason: string) => assert.equal(await mode(), 'none', reason);
    const inputs = () => page.evaluate(() => window.keyboardFixture.inputs);

    await page.goto(origin);
    await canvas.waitFor();
    await page.getByText('연결 중', { exact: true }).waitFor();
    await tap(10, 5);
    assert.deepEqual(await inputs(), [], 'A tap before input-ready must not send a click');
    await page.evaluate(() => window.keyboardFixture.write('', 'observer'));
    await page.getByText('보기 중 · 입력권 대기', { exact: true }).waitFor();
    await page.evaluate(() => window.keyboardFixture.ready(false));
    assert.equal(await open.isDisabled(), true);
    await open.tap({ force: true });
    await tap(10, 5);
    await noEditor('Both routes must stay closed in an observer pane');
    assert.deepEqual(await inputs(), [], 'An observer tap must not send a click');

    await page.reload();
    await canvas.waitFor();
    await page.evaluate(() => window.keyboardFixture.ready(true));
    await ready();
    await page.waitForFunction(() => window.keyboardFixture.scrolls.some(request => request.action === 'position'));
    await noEditor('A writable attach does not open the keyboard automatically');
    await keyboardSuppressed('The idle editor suppresses the soft keyboard');
    await page.evaluate(() => window.keyboardFixture.write('\x1b[?1000h\x1b[?1006h'));
    await settle();
    await tap(19, 5);
    await tap(10, 9);
    await noEditor('Other cells on the cursor row and column must stay closed');
    const ordinary = await position(19, 5);
    const adjacent = await position(20, 5);
    await canvas.evaluate((target, { x, y }) => {
      const finger = (clientX: number) => [new Touch({ identifier: 1, target, clientX, clientY: y })];
      target.dispatchEvent(new TouchEvent('touchstart', { bubbles: true, touches: finger(x - 1) }));
      target.dispatchEvent(new TouchEvent('touchend', { bubbles: true, cancelable: false, changedTouches: finger(x + 1) }));
    }, { x: (ordinary.x + adjacent.x) / 2, y: ordinary.y });
    await noEditor('Even a non-cancelable ordinary tap must not reach Ghostty focus');
    assert.deepEqual(await inputs(), [
      { kind: 'raw', data: '\x1b[<0;19;5M\x1b[<0;19;5m' },
      { kind: 'raw', data: '\x1b[<0;10;9M\x1b[<0;10;9m' },
      { kind: 'raw', data: '\x1b[<0;20;5M\x1b[<0;20;5m' },
    ], 'Each tap must send exactly one SGR press and release at the cell where the finger lifts');
    await page.evaluate(() => window.keyboardFixture.write('\x1b[?1000l\x1b[?1006l'));
    await settle();
    await page.locator('#keybar').getByRole('button', { name: 'Esc', exact: true }).tap();
    await noEditor('A normal key bar action should send a key without focusing the editor');
    const beforeGestures = await inputs();

    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd' | 'touchCancel', points: { x: number; y: number }[]) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map((point, id) => ({ ...point, id })) });
    const cursor = await position(10, 5);
    const pad = page.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
    const padPanel = page.locator('#direction-pad');
    await pad.tap();
    await padPanel.waitFor();
    await tap(10, 5);
    await padPanel.waitFor({ state: 'hidden' });
    await noEditor('A cursor tap that dismisses the pad must not open the keyboard');
    for (const [dx, dy, label] of [[0, 140, 'scroll'], [0, 12, 'short flick'], [40, 0, 'horizontal drag']] as const) {
      await touch('touchStart', [cursor]);
      await touch('touchMove', [{ x: cursor.x + dx, y: cursor.y + dy }]);
      await touch('touchEnd', []);
      await keyboardSuppressed(label);
    }
    await touch('touchStart', [cursor]);
    await touch('touchCancel', []);
    await keyboardSuppressed('Cancelled cursor tap');
    assert.deepEqual(await inputs(), beforeGestures, 'Pad dismissal, drag and cancellation must not send clicks');
    // Simulate leaked renderer/compatibility focus on either package version.
    await canvas.evaluate(target => {
      target.dispatchEvent(new Event('touchend', { bubbles: true, cancelable: true }));
      target.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
    });
    assert.equal(await editor.evaluate(el => document.activeElement === el), true);
    await keyboardSuppressed('Renderer focus cannot open a soft keyboard');
    await page.keyboard.press('x');
    await page.waitForFunction(() => window.keyboardFixture.inputs.some(input => input.kind === 'raw' && input.data === 'x'));
    const beforeLinks = await inputs();
    await editor.blur();
    await page.evaluate(text => window.keyboardFixture.write(text),
      `\x1b[5;10H${linkText(oscUrl, oscUrl)}\x1b[6;1H😀 ${autoUrl}\x1b[7;1H${linkText('mailto:a@example.test', 'https://cover.test/label')}\x1b[5;10H`);
    await settle();
    await tap(10, 5);
    await noEditor('An OSC 8 link on the cursor cell must not open the keyboard');
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl)]);
    await tap(4, 6);
    await noEditor('The first URL cell after a wide emoji must not open the keyboard');
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl), openArgs(autoUrl)]);
    await tap(2, 7);
    await noEditor('A blocked OSC 8 link must not focus the editor');
    const link = await position(10, 5);
    // Return to the original link before releasing; movement still disqualifies the tap.
    for (const moved of [{ ...link, y: link.y + 100 }, { ...link, x: link.x + 40 }]) {
      await touch('touchStart', [link]);
      await touch('touchMove', [moved]);
      await touch('touchMove', [link]);
      await touch('touchEnd', []);
    }
    const other = { x: link.x + 80, y: link.y + 30 };
    await touch('touchStart', [link]);
    await touch('touchStart', [link, other]);
    await touch('touchMove', [link, { ...other, x: other.x + 20 }]);
    await touch('touchEnd', []);
    await touch('touchStart', [await position(10, 5)]);
    await page.waitForTimeout(650);
    await touch('touchEnd', []);
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl), openArgs(autoUrl)],
      'Blocked OSC 8, scroll, drag, pinch and long press must not open a link');
    await noEditor('Link gestures must not open the keyboard');

    await page.evaluate(() => window.keyboardFixture.write('\x1b[5;1H\x1b[2K\x1b[5;10H'));
    await settle();
    const start = await position(10, 5);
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
    await keyboardSuppressed('Two fingers must never arm the editor');
    await touch('touchStart', [await position(10, 5)]);
    await page.waitForTimeout(650);
    await touch('touchEnd', []);
    await noEditor('Holding on the cursor cannot open the keyboard');

    await page.evaluate(() => window.keyboardFixture.write('\x1b[5;10Hword\x1b[5;10H'));
    await settle();
    await touch('touchStart', [await position(10, 5)]);
    await page.locator('.terminal-touch-highlight:visible').first().waitFor();
    await touch('touchEnd', []);
    await tap(10, 5);
    await page.locator('.terminal-touch-highlight:visible').first().waitFor({ state: 'hidden' });
    await noEditor('Dismissing a selection on the cursor must not open the keyboard');
    assert.deepEqual(await inputs(), beforeLinks, 'Links, scrollback, pinch, holds and selection dismissal must not send clicks');

    // The cursor still fits the grid but is clipped from the actual canvas surface.
    const edge = await position(10, 5);
    await canvas.evaluate((element, y) => { element.style.clipPath = `inset(${y - element.getBoundingClientRect().top + 2}px 0 0)`; }, edge.y);
    await page.touchscreen.tap(edge.x, edge.y + 5);
    await noEditor('A clipped cursor cannot open the keyboard even if its touch padding is visible');
    await canvas.evaluate(element => { element.style.clipPath = ''; });

    await toggle.tap();
    assert.equal(await open.isVisible(), false);
    const beforeCursorTap = (await inputs()).length;
    await tap(10, 5);
    await keyboardEnabled();
    assert.deepEqual((await inputs()).slice(beforeCursorTap), [{ kind: 'raw', data: '\x1b[<0;10;5M\x1b[<0;10;5m' }],
      'A live cursor tap must open the keyboard and send one click');
    const focusEvents = () => editor.getAttribute('data-focus-events');
    await editor.evaluate(el => {
      el.dataset.focusEvents = '';
      for (const type of ['blur', 'focus']) {
        el.addEventListener(type, () => { el.dataset.focusEvents += ` ${type}`; });
      }
    });
    await setKeyboardViewport(540);
    await setKeyboardViewport(924, 580);
    await keyboardEnabled('Growing a wider viewport must not be mistaken for closing the keyboard');
    // Android Back restores the viewport while the editor can remain focused.
    await setKeyboardViewport(600);
    await setKeyboardViewport(924);
    await keyboardSuppressed('Back clears text mode without blurring after a width change');
    assert.equal(await focusEvents(), '');
    await tap(10, 5);
    await keyboardEnabled();
    assert.equal(await focusEvents(), ' blur focus');
    await toggle.tap();
    await open.tap();
    await keyboardEnabled();
    assert.equal(await focusEvents(), ' blur focus blur focus');
    await cdp.send('Input.imeSetComposition', { text: '한', selectionStart: 1, selectionEnd: 1 });
    const preedit = page.locator('.ghostty-composition-view');
    await preedit.waitFor();
    assert.equal(await preedit.textContent(), '한');
    await setKeyboardViewport(600);
    await setKeyboardViewport(924);
    assert.equal(await mode(), 'text', 'Viewport restoration must not change the mode during IME');
    await open.tap();
    assert.equal(await focusEvents(), ' blur focus blur focus', 'Opening the keyboard must not blur during IME');
    const beforeTap = await inputs();
    await tap(4, 6);
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl), openArgs(autoUrl), openArgs(autoUrl)]);
    await keyboardEnabled();
    assert.equal(await preedit.textContent(), '한');
    assert.deepEqual(await inputs(), beforeTap, 'A link tap must not send or discard an in-progress composition');
    await cdp.send('Input.insertText', { text: '한글' });
    await preedit.waitFor({ state: 'hidden' });
    await page.waitForFunction(() => window.keyboardFixture.inputs.some(input => input.kind === 'raw' && input.data === '한글'));
    assert.deepEqual((await inputs()).slice(beforeTap.length), [{ kind: 'raw', data: '한글' }]);
    await page.waitForFunction(() => document.querySelector('textarea')?.inputMode === 'none');

    await open.tap();
    await cdp.send('Input.imeSetComposition', { text: '값', selectionStart: 1, selectionEnd: 1 });
    await preedit.waitFor();
    assert.equal(await preedit.textContent(), '값');
    const beforeClick = (await inputs()).length;
    await tap(19, 9);
    assert.deepEqual((await inputs()).slice(beforeClick), [
      { kind: 'raw', data: '값' },
      { kind: 'raw', data: '\x1b[<0;19;9M\x1b[<0;19;9m' },
    ], 'Tapping a panel must commit the pending syllable before sending the SGR click');
    await preedit.waitFor({ state: 'hidden' });

    await editor.blur();
    await page.evaluate(() => window.keyboardFixture.write('\x1b[8;12H\x1b[?25l'));
    await settle();
    await tap(10, 5);
    await tap(12, 8);
    await noEditor('Neither the old cursor cell nor a hidden cursor cell is a target');
    await open.tap();
    await keyboardEnabled();
    await cdp.send('Input.insertText', { text: '버튼' });
    await page.waitForFunction(() => window.keyboardFixture.inputs.some(input => input.kind === 'raw' && input.data === '버튼'));

    await cdp.send('Input.imeSetComposition', { text: '가', selectionStart: 1, selectionEnd: 1 });
    await preedit.waitFor();
    assert.equal(await preedit.textContent(), '가');
    await editor.blur();
    await keyboardSuppressed('Blurring an editor with visible preedit clears text mode');
    await page.evaluate(() => window.keyboardFixture.write('\x1b[?25h'));
    await settle();
    await tap(10, 5);
    await noEditor('Moving the cursor must remove the old hit target');
    await tap(12, 8);
    await keyboardEnabled();
    await setKeyboardViewport(600);
    const scrollCount = await page.evaluate(() => window.keyboardFixture.scrolls.length);
    const scrollStart = await position(12, 8);
    await touch('touchStart', [scrollStart]);
    await touch('touchMove', [{ ...scrollStart, y: scrollStart.y + 120 }]);
    await touch('touchEnd', []);
    await page.waitForFunction(count => window.keyboardFixture.scrolls.slice(count).some(request => request.action === 'wheel'),
      scrollCount);
    await keyboardEnabled('Scrolling with the keyboard open must preserve text mode and focus');
    await editor.blur();
    await setKeyboardViewport(924);
    await page.evaluate(() => window.keyboardFixture.end());
    await open.locator('xpath=self::*[@disabled]').waitFor();
    const beforeEndedTap = await inputs();
    await tap(12, 8);
    await noEditor('An ended stream cannot open the keyboard');
    assert.deepEqual(await inputs(), beforeEndedTap, 'An ended stream cannot send a click');
    await page.context().route(autoUrl, route => route.fulfill({ body: 'Link destination', contentType: 'text/plain' }));
    await page.evaluate(() => { window.allowTerminalPopup = true; });
    const [popup] = await Promise.all([page.waitForEvent('popup'), tap(4, 6)]);
    try {
      await popup.waitForLoadState();
      assert.equal(popup.url(), autoUrl);
      assert.equal(await popup.evaluate(() => window.opener === null), true);
    } finally { await popup.close(); }
    const [beforeBlur, focusedAfterBlur, modeAfterBlur] = await page.evaluate(async () => {
      const modulePath = '/src/terminal-keyboard.ts';
      const { bindTerminalKeyboard } = await import(modulePath) as typeof import('../src/terminal-keyboard.ts');
      const host = document.createElement('div');
      const input = host.appendChild(document.createElement('textarea'));
      document.body.appendChild(host);
      const controller = new AbortController();
      let composing = false;
      // Keep the renderer's composition flag set even after the native blur.
      const terminal = {
        get isComposing() { return composing; },
        focus() { input.focus(); },
      } as Parameters<typeof bindTerminalKeyboard>[0];
      try {
        bindTerminalKeyboard(terminal, host, input, controller.signal)();
        const before = input.inputMode;
        composing = true;
        input.blur();
        return [before, document.activeElement === input, input.inputMode];
      } finally {
        controller.abort();
        host.remove();
      }
    });
    assert.deepEqual([beforeBlur, focusedAfterBlur, modeAfterBlur], ['text', false, 'none'],
      'Native blur must clear text mode even when the renderer still reports composition');
    console.log('Mobile terminal taps: SGR click and suppression, HTTP(S), OSC 8, real popup, keyboard focus and native-editor IME');
  } finally {
    await cdp.detach();
    await page.close();
  }
}

export async function checkPiKeyboardOpen(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  try {
    const setKeyboardViewport = await mockKeyboardViewport(page);
    await setupFixture(page, 'pi');
    await page.goto(origin);
    await page.locator('#terminal canvas').waitFor();
    const input = page.locator('#terminal textarea');
    const focused = () => input.evaluate(el => document.activeElement === el);
    const tap = async (col: number, row: number) => {
      const { x, y } = await cellPosition(page, col, row);
      await page.touchscreen.tap(x, y);
      return focused();
    };
    const editor = async () => {
      const cols = Number((await page.locator('#dimensions').textContent())?.split('×')[0]);
      const border = '─'.repeat(cols);
      await page.evaluate(text => new Promise<void>(done => {
        window.keyboardFixture.write(text);
        requestAnimationFrame(() => requestAnimationFrame(() => done()));
      }), `\x1b[2J\x1b[2;1Hpi output\x1b[4;1H${border}\x1b[5;1Hpi input\x1b[6;1H${linkText(oscUrl, oscUrl)}\x1b[7;1H${border}\x1b[5;8H\x1b[?25l`);
    };
    await editor();
    await page.evaluate(() => window.keyboardFixture.ready(false));
    assert.equal(await tap(20, 5), false, 'pi observer cannot open a keyboard');
    await page.reload();
    await page.locator('#terminal canvas').waitFor();
    await page.evaluate(() => window.keyboardFixture.ready(true));
    await page.locator('#connection-indicator[data-ready=true]').waitFor();
    await editor();
    for (const row of [2, 4, 7, 8]) assert.equal(await tap(20, row), false, `pi row ${row} is not input`);
    assert.equal(await tap(2, 6), false, 'A link inside the editor takes priority');
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl)]);
    assert.equal(await tap(20, 6), true, 'The entire enclosed second row is input');
    assert.equal(await input.getAttribute('inputmode'), 'text');
    await input.blur();
    assert.equal(await input.getAttribute('inputmode'), 'none');
    await input.evaluate(el => {
      el.dataset.focusEvents = '';
      for (const type of ['blur', 'focus']) el.addEventListener(type, () => { el.dataset.focusEvents += ` ${type}`; });
    });
    assert.equal(await tap(20, 5), true, 'The entire hidden-caret row is input');
    await setKeyboardViewport(540);
    await setKeyboardViewport(844);
    assert.equal(await input.getAttribute('inputmode'), 'none');
    assert.equal(await tap(22, 6), true, 'A second tap can renew focus after Android Back');
    assert.equal(await input.getAttribute('inputmode'), 'text');
    assert.equal(await input.getAttribute('data-focus-events'), ' focus blur focus');
    await input.blur();
    await page.evaluate(() => new Promise<void>(done => {
      window.keyboardFixture.write('\x1b[2J\x1b[5;8H\x1b[?25l');
      requestAnimationFrame(() => requestAnimationFrame(() => done()));
    }));
    assert.equal(await tap(8, 5), false, 'A hidden caret with no editor borders is not a target');
    await page.evaluate(() => new Promise<void>(done => {
      window.keyboardFixture.write('\x1b[?25h');
      requestAnimationFrame(() => requestAnimationFrame(() => done()));
    }));
    assert.equal(await tap(20, 5), false, 'A visible cursor without borders does not activate the full row');
    assert.equal(await tap(8, 5), true, 'A visible cursor without borders is a point target');
    await input.blur();
    await editor();
    await page.clock.install();
    const setAgent = async (agent: 'pi' | undefined) => {
      await page.evaluate(value => { window.keyboardFixtureAgent = value; }, agent);
      await page.clock.fastForward(10_000);
      await page.locator('#pane-title').getByText(agent ? 'Fixture pi' : 'Fixture shell').waitFor();
    };
    await setAgent(undefined);
    assert.equal(await tap(20, 6), false, 'A pi exit updates hit testing without a new attach');
    await setAgent('pi');
    assert.equal(await tap(20, 6), true, 'A pi launch updates hit testing without a new attach');
    assert.equal(await input.getAttribute('data-focus-events') !== null, true, 'The original editor is still attached');
    console.log('pi editor: live profile, paired borders, visible cursor fallback, output exclusion, link priority and focus renewal');
  } finally { await page.close(); }
}

export async function checkDesktopLinks(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  try {
    await setupFixture(page);
    await page.goto(origin);
    await page.locator('#terminal canvas').waitFor();
    await page.evaluate(text => {
      window.keyboardFixture.ready(true);
      window.keyboardFixture.write(text);
    }, `\x1b[5;1H${linkText(oscUrl, oscUrl)}\x1b[6;1H${autoUrl}`);
    await page.locator('#connection-indicator[data-ready="true"]').waitFor();
    const settle = () => page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => done())));
    await settle();
    const osc = await cellPosition(page, 3, 5);
    const auto = await cellPosition(page, 3, 6);
    const click = (point: { x: number; y: number }) => page.mouse.click(point.x, point.y);
    const editor = page.locator('#terminal textarea');
    await editor.blur();
    await click(osc);
    assert.deepEqual(await editor.evaluate(el => [el.getAttribute('inputmode'), document.activeElement === el]), [null, true]);
    await click(auto);
    await settle();
    assert.deepEqual(await openedLinks(page), [], 'Plain desktop clicks must not open links');
    await page.keyboard.down('Control');
    await click(osc);
    await page.keyboard.up('Control');
    await page.keyboard.down('Meta');
    await click(auto);
    await page.keyboard.up('Meta');
    await settle();
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl), openArgs(autoUrl)]);
    console.log('Desktop terminal links: no navigation on plain click; Ctrl and Cmd still open links');
  } finally { await page.close(); }
}
