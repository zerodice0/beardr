import assert from 'node:assert/strict';
import type { Browser, Page } from 'playwright';
import type { TerminalScroll } from '../src/transport.ts';

declare global {
  interface Window {
    touchFixture: { ready: (allowed: boolean) => void; write: (text: string) => void; scrolls: TerminalScroll[] };
    openedTerminalLinks: unknown[][];
    allowTerminalPopup: boolean;
  }
}

async function setupFixture(page: Page, origin: string, writable = true) {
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
      class TouchTransport extends FakeTransport {
        attach() {
          let controller, offset = 0;
          const fixture = window.touchFixture = {
            scrolls: [], write(text, snapshotRole) {
              const data = new TextEncoder().encode(text);
              controller.enqueue({ data, offset: offset += data.byteLength, snapshotRole });
            },
          };
          const inputReady = new Promise(resolve => { fixture.ready = resolve; });
          const output = new ReadableStream({ start(value) { controller = value; } });
          fixture.write('\\x1b[2J', 'observer');
          return { output, inputReady, ended: new Promise(() => {}), close: () => controller.close(), resize() {}, ack() {},
            async write() {}, async sendKeys() {}, async scroll(request) { fixture.scrolls.push(request); return 0; },
          };
        }
      }
      for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(new TouchTransport()).catch(showStartupError);` }));
  await page.goto(origin);
  await page.getByText('보기 중 · 입력권 대기', { exact: true }).waitFor();
  await page.evaluate(allowed => window.touchFixture.ready(allowed), writable);
  if (writable) await page.locator('#connection-indicator[data-ready="true"]').waitFor();
}

const canvas = (page: Page) => page.locator('#terminal canvas');
const openedLinks = (page: Page) => page.evaluate(() => window.openedTerminalLinks);
const openArgs = (url: string) => [url, '_blank', 'noopener,noreferrer'];
const oscUrl = 'https://osc.test/destination';
const autoUrl = 'http://auto.test/m';
const linkText = (url: string, label: string) => `\x1b]8;;${url}\x07${label}\x1b]8;;\x07`;
const write = async (page: Page, text: string) => {
  await page.evaluate(data => window.touchFixture.write(data), text);
  await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
};

function cellPosition(page: Page, col: number, row: number) {
  return canvas(page).evaluate((element, [col, row]) => {
    const [cols, rows] = document.getElementById('dimensions')!.textContent!.split('×').map(Number);
    const { left, top, width, height } = element.getBoundingClientRect();
    return { x: left + (col - 0.5) * width / cols, y: top + (row - 0.5) * height / rows };
  }, [col, row]);
}

const noEditor = async (page: Page) => assert.equal(await page.evaluate(() => {
  const active = document.activeElement;
  return active instanceof HTMLElement && (active.isContentEditable || active.matches('textarea, input'));
}), false, 'A handled touch must not focus terminal input');

export async function checkMobileLinks(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    await setupFixture(page, origin);
    const position = (col: number, row: number) => cellPosition(page, col, row);
    const tap = async (col: number, row: number) => {
      const { x, y } = await position(col, row);
      await page.touchscreen.tap(x, y);
    };
    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', points: { x: number; y: number }[]) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map((point, id) => ({ ...point, id })) });
    const wrapped = 'https://wrap.test/' + 'a'.repeat(25) + '/complete';
    const cols = Number((await page.locator('#dimensions').textContent())?.split('×')[0]);
    const wrapStart = cols - 21;
    await write(page, `\x1b[5;10H${linkText(oscUrl, 'Open docs')}\x1b[6;1H😀 ${autoUrl}` +
      `\x1b[7;1H${linkText('mailto:a@example.test', 'https://cover.test/label')}\x1b[9;${wrapStart}H${wrapped}` +
      '\x1b[12;1Hhttps://hard.test/a\r\nnot-part-of-url');
    // Ghostty focuses on attach independently of touches; start with the keyboard closed.
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    const expected = [];
    for (const [col, row, url] of [[10, 5, oscUrl], [4, 6, autoUrl], [wrapStart + 1, 9, wrapped],
      [2, 10, wrapped], [3, 12, 'https://hard.test/a']] as const) {
      await tap(col, row);
      expected.push(openArgs(url));
      assert.deepEqual(await openedLinks(page), expected, `Link at ${col},${row}`);
      await noEditor(page);
    }
    await tap(2, 7);
    const link = await position(10, 5);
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
    assert.deepEqual(await openedLinks(page), expected, 'Blocked OSC 8, scroll, drag, pinch and long press cannot open links');
    await noEditor(page);
    await page.context().route(autoUrl, route => route.fulfill({ body: 'Link destination', contentType: 'text/plain' }));
    await page.evaluate(() => { window.allowTerminalPopup = true; });
    const [popup] = await Promise.all([page.waitForEvent('popup'), tap(4, 6)]);
    try {
      await popup.waitForLoadState();
      assert.equal(popup.url(), autoUrl);
      assert.equal(await popup.evaluate(() => window.opener), null);
    } finally { await popup.close(); }
    assert.deepEqual(await openedLinks(page), [...expected, openArgs(autoUrl)]);
    await noEditor(page);
    await tap(10, 2);
    assert.equal(await page.locator('#terminal textarea').evaluate(el => document.activeElement === el), true,
      'A normal terminal tap still opens the editor');
  } finally {
    await cdp.detach();
    await page.close();
  }
}

export async function checkDesktopLinks(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  try {
    await setupFixture(page, origin);
    await write(page, `\x1b[5;1H${linkText(oscUrl, 'Open docs')}\x1b[6;1H${autoUrl}`);
    const osc = await cellPosition(page, 3, 5);
    const auto = await cellPosition(page, 3, 6);
    const click = (point: { x: number; y: number }) => page.mouse.click(point.x, point.y);
    await click(osc);
    await click(auto);
    assert.deepEqual(await openedLinks(page), [], 'Plain desktop clicks must not open links');
    await page.keyboard.down('Control');
    await click(osc);
    await page.keyboard.up('Control');
    await page.keyboard.down('Meta');
    await click(auto);
    await page.keyboard.up('Meta');
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl), openArgs(autoUrl)]);
    console.log('Terminal links: mobile OSC 8, plain and soft-wrapped URLs, gesture exclusions and focus; desktop modifier clicks');
  } finally { await page.close(); }
}
