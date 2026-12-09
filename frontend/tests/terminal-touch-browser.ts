import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { Browser, Page } from 'playwright';
import type { TerminalScroll } from '../src/transport.ts';

declare global {
  interface Window {
    touchFixture: { ready: (allowed: boolean) => void; write: (text: string) => void; scrolls: TerminalScroll[]; inputs: string[] };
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
        async listPanes() {
          return (await super.listPanes()).map(pane => ({ ...pane, agent: undefined }));
        }
        attach() {
          let controller, offset = 0;
          const fixture = window.touchFixture = {
            scrolls: [], inputs: [], write(text, snapshotRole) {
              const data = new TextEncoder().encode(text);
              controller.enqueue({ data, offset: offset += data.byteLength, snapshotRole });
            },
          };
          const inputReady = new Promise(resolve => { fixture.ready = resolve; });
          const output = new ReadableStream({ start(value) { controller = value; } });
          fixture.write('\\x1b[2J', 'observer');
          return { output, inputReady, ended: new Promise(() => {}), close: () => controller.close(), resize() {}, ack() {},
            async write(data) { fixture.inputs.push(data); }, async sendKeys(keys) { fixture.inputs.push(...keys); },
            async scroll(request) { fixture.scrolls.push(request); return 0; },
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
    const wrappedOsc = 'https://osc.test/longer-path';
    const neighboringUrl = 'https://near.test/';
    await write(page, `\x1b[3;${cols - 14}H${linkText(wrappedOsc, wrappedOsc)}\x1b[5;10H${linkText(oscUrl, oscUrl)}` +
      `\x1b[8;1H${linkText(oscUrl, oscUrl.slice(8))}${linkText(neighboringUrl, 'near.test')}` +
      `\x1b[6;1H😀 ${autoUrl}\x1b[7;1H${linkText('mailto:a@example.test', 'https://cover.test/label')}` +
      `\x1b[9;${wrapStart}H${wrapped}\x1b[12;1Hhttps://hard.test/a\r\nnot-part-of-url`);
    await noEditor(page);
    const expected: string[][] = [];
    const dpad = page.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
    const padPanel = page.locator('#direction-pad');
    await dpad.tap();
    await padPanel.waitFor();
    await tap(10, 5);
    await padPanel.waitFor({ state: 'hidden' });
    assert.deepEqual(await openedLinks(page), [], 'The touch that dismisses the pad must not open a link');
    await noEditor(page);
    for (const [col, row, url] of [[cols - 12, 3, wrappedOsc], [3, 4, wrappedOsc], [10, 5, oscUrl],
      [4, 6, autoUrl], [2, 8, oscUrl], [oscUrl.length - 6, 8, neighboringUrl],
      [wrapStart + 1, 9, wrapped], [2, 10, wrapped], [3, 12, 'https://hard.test/a']] as const) {
      await tap(col, row);
      expected.push(openArgs(url));
      assert.deepEqual(await openedLinks(page), expected, `Link at ${col},${row}`);
      await noEditor(page);
    }
    const pad = (prefix: string, host: string) => {
      const start = `https://${host}/`;
      return start + 'a'.repeat(cols - 1 - prefix.length - start.length);
    };
    const paragraph = pad(' ', 'paragraph.test');
    const code = pad('   ', 'code.test');
    const list = pad(' - ', 'list.test');
    const hard = pad(' ', 'hard-break.test');
    await write(page, `\x1b[15;1H ${paragraph}\r\n /paragraph-path` +
      `\x1b[18;1H   ${code}\r\n /code-path` +
      `\x1b[21;1H - ${list}\r\n   /list-path` +
      `\x1b[24;1H ${hard}\r\n Next sentence.` +
      `\x1b[27;1H - ${list}\r\n - /new-item` +
      `\x1b[30;1H ${hard}\r\n Anotherword` +
      `\x1b[33;1H ${hard}\r\n https://single.test/path`);
    for (const [col, row, url] of [[3, 15, `${paragraph}/paragraph-path`], [5, 16, `${paragraph}/paragraph-path`],
      [5, 18, `${code}/code-path`], [5, 19, `${code}/code-path`],
      [5, 21, `${list}/list-path`], [5, 22, `${list}/list-path`], [3, 24, hard], [5, 27, list],
      [3, 30, hard], [3, 33, hard], [3, 34, 'https://single.test/path']] as const) {
      await tap(col, row);
      expected.push(openArgs(url));
      assert.deepEqual(await openedLinks(page), expected, `Redrawn link at ${col},${row}`);
      await noEditor(page);
    }
    const setRows = (rows: string[]) => write(page, rows.map((text, i) => `\x1b[${15 + i};1H\x1b[2K${text}`).join(''));
    const expectLink = async (col: number, row: number, url: string) => {
      await tap(col, row);
      expected.push(openArgs(url));
      assert.deepEqual(await openedLinks(page), expected, `Inferred link at ${col},${row}`);
      await noEditor(page);
    };
    const expectPlain = async (col: number, row: number) => {
      await tap(col, row);
      assert.deepEqual(await openedLinks(page), expected, `Not part of an inferred URL at ${col},${row}`);
      await noEditor(page);
    };
    const underline = (text: string) => `\x1b[4m${text}\x1b[24m`;
    const issue = `${paragraph.slice(0, -10)}/issues/12`;
    const labelled = pad(' '.repeat(6), 'inline.test'); // One margin, four Hangul cells and a colon.
    for (const [first, url, tail, suffix, styled] of [
      [` ${paragraph}`, paragraph, 'a/end', ' 를 참고하세요'],
      [` ${underline(paragraph)}`, paragraph, 'end', ' for details.', true],
      [` ${paragraph}`, paragraph, 'README', '에서'],
      [` ${issue}`, issue, '34', ' 참고'],
      [` 주소:${labelled}`, labelled, 'a/end', '. See details.'],
      ...[['(', ')'], ['[', ']'], ['<', '>'], ['"', '"']].map(([opening, closing]) => {
        const wrapped = pad(` ${opening}`, 'inline.test');
        return [` ${opening}${wrapped}`, wrapped, 'end', closing] as const;
      }),
    ] as const) {
      await setRows([first, ` ${styled ? underline(tail) : tail}${suffix}`, '']);
      await expectLink(cols - url.length, 15, url + tail);
      await expectLink(2, 16, url + tail);
      await expectLink(1 + tail.length, 16, url + tail);
      await expectPlain(2 + tail.length, 16); // Space, closing punctuation, or Hangul is not part of the link.
    }
    const src = `${paragraph.slice(0, -4)}/src`;
    await setRows([` ${src}`, ' /file.ts.', '']);
    await expectLink(3, 15, `${src}/file.ts`);
    await expectLink(2, 16, `${src}/file.ts`);
    await expectPlain(10, 16); // The sentence-ending dot is not a link cell.
    await setRows([` ${underline(src)}`, ` ${underline('/dir/file')}`, '']);
    await expectLink(2, 16, `${src}/dir/file`);
    const fullPath = '/directory/'.padEnd(cols - 2, 'a');
    await setRows([` ${src}`, ` ${fullPath}`, ' /file.ts']);
    for (const row of [15, 16, 17]) await expectLink(3, row, `${src}${fullPath}/file.ts`);
    const edge = hard.padEnd(cols, 'a');
    for (const margin of [0, 1]) {
      const prefix = ' '.repeat(margin);
      const atEdge = margin === 0 ? edge : hard;
      const middle = 'a'.repeat(cols - margin * 2);
      await setRows([prefix + atEdge, `${prefix}for details.`, '']);
      await expectLink(3, 15, atEdge);
      await expectPlain(3, 16);
      await setRows([prefix + atEdge, prefix + middle, `${prefix}Next sentence.`]);
      await expectLink(3, 15, atEdge + middle);
      await expectLink(3, 16, atEdge + middle);
      await expectPlain(3, 17);
    }
    const archive = pad(' ', 'archive.test');
    const nestedStart = 'web/https://inner.test/';
    const nested = nestedStart.padEnd(cols - 2, 'a');
    await setRows([` ${archive}`, ` ${nested}`, ' xy']);
    for (const [col, row] of [[3, 15], [3, 16], [nestedStart.length, 16], [3, 17]]) {
      await expectLink(col, row, `${archive}${nested}xy`);
    }
    const query = `${paragraph.slice(0, -9)}?key=abcd`;
    await setRows([` ${query}`, ' xyz', '']);
    await expectLink(3, 15, query + 'xyz');
    await expectLink(4, 16, query + 'xyz');
    const redirect = `${paragraph.slice(0, -5)}?url=`;
    const destination = `${pad(' ', 'inner.test').slice(0, -5)}?key=`;
    await setRows([` ${redirect}`, ` ${destination}`, ' abc']);
    for (const [col, row] of [[3, 15], [3, 16], [3, 17]]) {
      await expectLink(col, row, `${redirect}${destination}abc`);
    }
    for (const following of ['-'.repeat(cols - 2), '='.repeat(cols - 2), '/home/fixture', '../local/file', 'brief']) {
      await setRows([` ${hard}`, ` ${following}`, '']);
      await expectLink(3, 15, hard);
      await expectPlain(3, 16);
    }
    await setRows([` ${query}`, ' 1. New item', '']);
    await expectLink(3, 15, query);
    await expectPlain(3, 16);
    const afterWords = pad(' See ', 'prose.test');
    await setRows([` See ${afterWords}`, ' end/path', '']);
    await expectLink(7, 15, afterWords);
    await expectPlain(3, 16);

    await write(page, `\x1b[8;1H${linkText('file:///tmp/fixture', 'Local file')}` +
      '\x1b[35;1Htel:123456789\x1b[36;1Hssh://host.test/path');
    for (const row of [7, 8, 35, 36]) {
      await tap(2, row);
      assert.deepEqual(await openedLinks(page), expected, `Unsupported link on row ${row} must not open`);
      await noEditor(page);
    }
    await noEditor(page);
    const link = await position(10, 5);
    for (const moved of [{ ...link, y: link.y + 100 }, { ...link, x: link.x + 40 }]) {
      await touch('touchStart', [link]);
      await touch('touchMove', [moved]);
      await touch('touchMove', [link]);
      await touch('touchEnd', []);
      await noEditor(page);
    }
    const other = { x: link.x + 80, y: link.y + 30 };
    await touch('touchStart', [link]);
    await touch('touchStart', [link, other]);
    await touch('touchMove', [link, { ...other, x: other.x + 20 }]);
    await touch('touchEnd', []);
    await noEditor(page);
    // The pinch resizes the grid; restore the link to a known visible row.
    await write(page, `\x1b[5;1H\x1b[2K${linkText(oscUrl, 'Open docs')}`);
    await touch('touchStart', [await position(2, 5)]);
    await page.locator('.terminal-touch-highlight:visible').first().waitFor({ timeout: 2000 });
    await touch('touchEnd', []);
    assert.deepEqual(await openedLinks(page), expected, 'Blocked OSC 8, scroll, drag, pinch and long press cannot open links');
    await noEditor(page);
    await tap(10, 2); // Dismiss the selection from holding the OSC 8 label.
    await noEditor(page);
    const popupUrl = 'https://xn--bcher-kva.test/documentation/start';
    await write(page, `\x1b[2J\x1b[6;1H${linkText('https://bücher.test/documentation/start', 'https://docs.test/start')}`);
    await page.context().route(popupUrl, route => route.fulfill({ body: 'Link destination', contentType: 'text/plain' }));
    const dialog = page.getByRole('alertdialog', { name: '다른 주소로 연결되는 링크' });
    const cancel = dialog.getByRole('button', { name: '취소', exact: true });
    const open = dialog.getByRole('button', { name: '열기', exact: true });
    const copy = dialog.getByRole('button', { name: '주소 복사', exact: true });
    const copied = dialog.getByRole('button', { name: '복사됨', exact: true });
    const copyStatus = dialog.getByRole('status');
    const editor = page.locator('#terminal textarea');
    const focused = (locator: typeof editor) => locator.evaluate(el => document.activeElement === el);
    const focusWithoutKeyboard = () => editor.evaluate(el => [document.activeElement === el, el.getAttribute('inputmode')]);
    await page.getByRole('button', { name: '키보드 열기', exact: true }).tap();
    assert.equal(await editor.getAttribute('inputmode'), 'text');
    await tap(4, 6);
    await dialog.waitFor();
    assert.equal(await dialog.locator('strong').textContent(), 'xn--bcher-kva.test');
    assert.equal(await dialog.locator('#terminal-link-url').textContent(), popupUrl);
    assert.equal(await focused(cancel), true, 'Initial focus is on the safe choice');
    assert.deepEqual(await openedLinks(page), expected, 'A hidden destination cannot open without confirmation');
    const buttons = await Promise.all([cancel, copy, open].map(button => button.boundingBox()));
    assert.ok(buttons.every(button => button?.height === 44 && button.y === buttons[0]?.y), 'All actions share one touch-sized row');
    const evidence = new URL('../../spike/output/link-copy/', import.meta.url);
    await mkdir(evidence, { recursive: true });
    await page.screenshot({ path: fileURLToPath(new URL('phone-390x844.png', evidence)) });
    const beforeKeys = await page.evaluate(() => window.touchFixture.inputs.slice());
    await page.keyboard.press('x');
    await page.keyboard.press('Tab');
    assert.equal(await focused(copy), true);
    await page.keyboard.press('Tab');
    assert.equal(await focused(open), true);
    await page.keyboard.press('Shift+Tab');
    assert.equal(await focused(copy), true);
    await page.keyboard.press('Shift+Tab');
    assert.equal(await focused(cancel), true);

    await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin });
    try {
      await copy.tap();
      await copied.waitFor();
      assert.equal(await copyStatus.textContent(), '주소를 복사했습니다.');
      assert.equal(await page.evaluate(() => navigator.clipboard.readText()), popupUrl);
      assert.deepEqual(await focusWithoutKeyboard(), [false, 'none']);
      assert.deepEqual(await openedLinks(page), expected, 'Copying does not open a tab');
      await copy.waitFor();
      assert.equal(await dialog.isVisible(), true, 'Copying leaves the confirmation open');
    } finally { await page.context().clearPermissions(); }

    for (const clipboardAvailable of [true, false]) {
      await page.evaluate(available => Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: available ? { writeText: () => Promise.reject(new DOMException('Denied', 'NotAllowedError')) } : undefined,
      }), clipboardAvailable);
      try {
        if (clipboardAvailable) {
          await copy.focus();
          await page.keyboard.press('Enter');
          assert.equal(await focused(copy), true, 'Keyboard copy preserves the focused button');
        } else await copy.tap();
        await dialog.getByText('자동으로 복사하지 못했습니다. 주소를 직접 복사하세요.').waitFor();
        assert.equal(await page.evaluate(() => window.getSelection()?.toString()), popupUrl);
        assert.deepEqual(await focusWithoutKeyboard(), [false, 'none']);
        assert.deepEqual(await openedLinks(page), expected, 'The manual fallback does not open a tab');
        assert.equal(await dialog.isVisible(), true);
      } finally { await page.evaluate(() => Reflect.deleteProperty(navigator, 'clipboard')); }
    }
    await cancel.tap();
    await dialog.waitFor({ state: 'hidden' });
    assert.deepEqual(await openedLinks(page), expected, 'Cancellation must not open a tab');
    assert.deepEqual(await page.evaluate(() => window.touchFixture.inputs), beforeKeys, 'Dialog keys must not reach the terminal');
    assert.equal(await page.evaluate(() => window.getSelection()?.toString()), '', 'Closing clears the fallback selection');
    assert.deepEqual(await focusWithoutKeyboard(), [true, 'none']);
    await tap(4, 6);
    await dialog.waitFor();
    assert.equal(await copyStatus.textContent(), '', 'A reopened dialog starts without stale copy feedback');
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    assert.deepEqual(await openedLinks(page), expected, 'Escape must not open a tab');
    assert.deepEqual(await focusWithoutKeyboard(), [true, 'none']);
    await tap(4, 6);
    await dialog.waitFor();
    await page.evaluate(() => { window.allowTerminalPopup = true; });
    const [popup] = await Promise.all([page.waitForEvent('popup'), open.tap()]);
    try {
      await popup.waitForLoadState();
      assert.equal(popup.url(), popupUrl);
      assert.equal(await popup.evaluate(() => window.opener), null);
    } finally { await popup.close(); }
    await dialog.waitFor({ state: 'hidden' });
    assert.deepEqual(await openedLinks(page), [...expected, openArgs(popupUrl)]);
    assert.deepEqual(await focusWithoutKeyboard(), [true, 'none']);

    await page.evaluate(() => { window.allowTerminalPopup = false; });
    const currentCols = Number((await page.locator('#dimensions').textContent())?.split('×')[0]);
    const prefix = 'https://clip.test/#';
    const clippedUrl = `${prefix}https://docs.test/`;
    await write(page, `\x1b[2J\x1b[1;${currentCols - prefix.length + 1}H${linkText(clippedUrl, clippedUrl)}`);
    await tap(3, 2);
    const beforeScroll = [...expected, openArgs(popupUrl), openArgs(clippedUrl)];
    assert.deepEqual(await openedLinks(page), beforeScroll, 'A fully visible matching label opens immediately');
    await write(page, '\x1b[999;1H\r\n'); // Move the prefix into scrollback without modifying the rest of the hyperlink.
    await tap(3, 1);
    await dialog.waitFor();
    assert.equal(await dialog.locator('strong').textContent(), 'clip.test');
    assert.deepEqual(await openedLinks(page), beforeScroll, 'An offscreen part of the label cannot suppress confirmation');
    await cancel.tap();

    const ipv4Url = 'https://0x7f.1/guide';
    await write(page, `\x1b[2J\x1b[6;1H${linkText(ipv4Url, 'https://127.0.0.1/guide')}`);
    await tap(3, 6);
    await dialog.waitFor();
    assert.equal(await dialog.locator('strong').textContent(), '127.0.0.1');
    assert.deepEqual(await openedLinks(page), beforeScroll, 'A raw ambiguous destination cannot bypass confirmation');
    await cancel.tap();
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
    const pad = page.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
    const padPanel = page.locator('#direction-pad');
    await pad.click();
    await padPanel.waitFor();
    await page.keyboard.down('Control');
    await click(auto);
    await page.keyboard.up('Control');
    await padPanel.waitFor({ state: 'hidden' });
    assert.deepEqual(await openedLinks(page), [], 'The modifier click that dismisses the pad must not open a link');
    await page.keyboard.down('Control');
    await click(osc);
    await page.keyboard.up('Control');
    const dialog = page.getByRole('alertdialog', { name: '다른 주소로 연결되는 링크' });
    await dialog.waitFor();
    assert.deepEqual(await openedLinks(page), [], 'Renderer modifier clicks cannot bypass confirmation');
    await dialog.getByRole('button', { name: '열기' }).click();
    await page.keyboard.down('Meta');
    await click(auto);
    await page.keyboard.up('Meta');
    assert.deepEqual(await openedLinks(page), [openArgs(oscUrl), openArgs(autoUrl)]);
    console.log('Terminal links: mobile and desktop OSC 8 confirmation, plain and wrapped URLs, gesture exclusions and focus');
  } finally { await page.close(); }
}

export async function checkMobileSelection(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await setupFixture(page, origin);
    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', points: { x: number; y: number }[]) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map((point, id) => ({ ...point, id })) });
    const position = (col: number, row: number) => cellPosition(page, col, row);
    const tap = async (col: number, row: number) => {
      const { x, y } = await position(col, row);
      await page.touchscreen.tap(x, y);
    };
    const copy = page.getByRole('button', { name: '복사', exact: true });
    const highlight = page.locator('.terminal-touch-highlight:visible');
    const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
    const hold = async (col: number, row: number) => {
      await touch('touchStart', [await position(col, row)]);
      await highlight.first().waitFor({ timeout: 2000 });
    };
    const output = 'before 한글 뒤\x1b[6;1H둘째 end';
    // Seed local scrollback to exercise viewport coordinates beyond the first buffer row.
    await write(page, '\x1b[999;1H' + 'past output\r\n'.repeat(12) + '\x1b[2J\x1b[5;1H' + output);
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    await hold(9, 5); // The second cell of the first wide glyph.
    assert.equal(await canvas(page).evaluate(el => el.dispatchEvent(new PointerEvent('contextmenu', {
      bubbles: true, cancelable: true, pointerType: 'touch',
    }))), false, 'A touch context menu must be cancelled');
    await touch('touchEnd', []);
    await copy.waitFor();
    await noEditor(page);
    const [copyBox, markBox] = await Promise.all([copy.boundingBox(), highlight.first().boundingBox()]);
    assert.ok(copyBox && copyBox.width >= 44 && copyBox.height >= 44 && copyBox.x >= 0 && copyBox.y >= 0 &&
      copyBox.x + copyBox.width <= 390 && copyBox.y + copyBox.height <= 844, 'Copy has a 44px target inside the viewport');
    assert.ok(markBox && (copyBox.y >= markBox.y + markBox.height || copyBox.y + copyBox.height <= markBox.y ||
      copyBox.x >= markBox.x + markBox.width || copyBox.x + copyBox.width <= markBox.x), 'Copy does not cover the highlight');
    // Redrawing the same text or changing an unrelated status line preserves selection.
    await write(page, '\x1b[5;8H한글\x1b[12;1Hnew status');
    assert.equal(await copy.isVisible(), true);
    await copy.tap();
    assert.equal(await clipboard(), '한글');
    await copy.waitFor({ state: 'hidden' });
    await hold(9, 5);
    await touch('touchEnd', []);
    await copy.waitFor();
    // The selected row changed, even though its selected letters did not.
    await write(page, '\x1b[5;1HBEFORE');
    await copy.waitFor({ state: 'hidden' });
    assert.equal(await highlight.count(), 0);

    await write(page, '\x1b[5;1H' + output);
    await hold(8, 5);
    await touch('touchMove', [await position(6, 6)]);
    await touch('touchEnd', []);
    await copy.waitFor();
    await page.screenshot({ path: fileURLToPath(new URL('../../spike/output/phase1-final/touch-selection.png', import.meta.url)) });
    await copy.tap();
    assert.equal(await clipboard(), '한글 뒤\n둘째 e');
    assert.equal(await page.evaluate(() => window.touchFixture.scrolls.some(request => request.action === 'wheel')),
      false, 'Selection dragging sends no wheel');

    await hold(2, 6);
    await touch('touchMove', [await position(8, 5)]);
    await touch('touchEnd', []);
    await copy.tap();
    assert.equal(await clipboard(), '한글 뒤\n둘째', 'Dragging up extends from the first word without splitting a wide glyph');

    const cols = Number((await page.locator('#dimensions').textContent())?.split('×')[0]);
    await write(page, `\x1b[9;${cols - 5}Hhello world`);
    await hold(cols - 3, 9);
    await touch('touchMove', [await position(5, 10)]);
    await touch('touchEnd', []);
    await copy.tap();
    assert.equal(await clipboard(), 'hello world', 'Retain the printed space at a soft-wrap boundary');

    const editor = page.locator('#terminal textarea');
    await editor.focus();
    await editor.evaluate(el => {
      el.dataset.copyBlur = 'false';
      el.addEventListener('blur', () => { el.dataset.copyBlur = 'true'; }, { once: true });
    });
    for (const fallback of [false, true]) {
      if (fallback) await page.evaluate(() => {
        Object.defineProperty(navigator.clipboard, 'writeText', { value: async () => { throw new Error('Denied'); } });
      });
      await hold(fallback ? 2 : 8, fallback ? 6 : 5);
      await touch('touchEnd', []);
      await copy.tap();
      await page.waitForFunction(text => navigator.clipboard.readText().then(value => value === text), fallback ? '둘째' : '한글');
      assert.equal(await editor.evaluate(el => document.activeElement === el && el.dataset.copyBlur === 'false'), true,
        'Tapping copy does not blur an already focused terminal editor');
    }
    await page.getByRole('button', { name: '키보드 열기', exact: true }).tap();
    assert.equal(await editor.getAttribute('inputmode'), 'text');
    // Deny direct copy as well so the fallback must blur and restore the editor.
    await editor.evaluate(el => {
      const exec = document.execCommand.bind(document);
      document.execCommand = (command, ...args) => {
        if (command === 'copy' && document.activeElement === el) return false;
        if (command === 'copy' && document.activeElement instanceof HTMLTextAreaElement) {
          el.dataset.copyFallbackMode = document.activeElement.inputMode;
        }
        return exec(command, ...args);
      };
    });
    await hold(8, 5);
    await touch('touchEnd', []);
    await copy.tap();
    await page.waitForFunction(() => navigator.clipboard.readText().then(value => value === '한글'));
    assert.equal(await editor.getAttribute('data-copy-fallback-mode'), 'none');
    assert.deepEqual(await editor.evaluate(el => [el.getAttribute('inputmode'), document.activeElement === el]), ['none', true],
      'Restoring the terminal editor after copy must not arm the keyboard');
    await editor.blur();

    await write(page, `\x1b[7;1H${linkText(oscUrl, 'Open docs')}`);
    await hold(1, 7);
    await touch('touchEnd', []);
    await copy.waitFor();
    await tap(7, 7);
    await copy.waitFor({ state: 'hidden' });
    assert.equal(await highlight.count(), 0);
    await noEditor(page);
    assert.deepEqual(await openedLinks(page), [], 'Holding and dismissing on an OSC 8 label cannot open it');

    await touch('touchStart', [await position(8, 5)]);
    await touch('touchMove', [await position(8, 15)]);
    await touch('touchEnd', []);
    await page.waitForFunction(() => window.touchFixture.scrolls.some(request => request.action === 'wheel'));
    assert.equal(await copy.isHidden(), true);

    await touch('touchStart', [await position(7, 5)]); // Printed space after 'before'.
    await page.waitForTimeout(650);
    assert.equal(await highlight.count(), 0);
    const beforeBlankDrag = await page.evaluate(() => window.touchFixture.scrolls.length);
    await touch('touchMove', [await position(7, 15)]);
    await touch('touchEnd', []);
    await page.waitForFunction(from => window.touchFixture.scrolls.slice(from).some(request => request.action === 'wheel'), beforeBlankDrag);
    assert.equal(await copy.isHidden(), true);
    await noEditor(page);

    for (const col of [7, 30]) { // Printed space and an unprinted cell.
      await touch('touchStart', [await position(col, 5)]);
      await page.waitForTimeout(650);
      await touch('touchEnd', []);
      assert.equal(await highlight.count(), 0);
      assert.equal(await copy.isHidden(), true);
      await noEditor(page);
    }
    await tap(7, 5);
    await noEditor(page); // A short tap outside the cursor must not open the keyboard.

    await hold(8, 5);
    await touch('touchEnd', []);
    await copy.waitFor();
    await page.setViewportSize({ width: 360, height: 740 });
    await copy.waitFor({ state: 'hidden' });
    assert.equal(await highlight.count(), 0);

    await hold(8, 5);
    await touch('touchEnd', []);
    await copy.waitFor();
    const first = await position(8, 5);
    const second = await position(16, 5);
    await touch('touchStart', [first, second]);
    await touch('touchMove', [first, await position(19, 5)]);
    await touch('touchEnd', []);
    await copy.waitFor({ state: 'hidden' });
    assert.equal(await highlight.count(), 0);
    await noEditor(page);

    await hold(8, 5);
    await touch('touchEnd', []);
    await copy.waitFor();
    await page.locator('#pane-toggle').tap();
    await page.getByRole('button', { name: '셸 터미널', exact: true }).tap();
    await copy.waitFor({ state: 'hidden' });
    assert.equal(await highlight.count(), 0);
  } finally {
    await cdp.detach();
    await page.close();
  }

  const observer = await browser.newPage({ viewport: { width: 320, height: 560 }, isMobile: true, hasTouch: true });
  const observerCdp = await observer.context().newCDPSession(observer);
  try {
    await observer.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await setupFixture(observer, origin, false);
    await write(observer, '\x1b[5;1H보기 전용');
    await observer.evaluate(() => {
      (document.activeElement as HTMLElement | null)?.blur();
      Object.defineProperty(navigator.clipboard, 'writeText', { value: async () => { throw new Error('Denied'); } });
    });
    const x = await cellPosition(observer, 6, 5);
    await observerCdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [x] });
    await observer.locator('.terminal-touch-highlight:visible').first().waitFor();
    await observerCdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    const copy = observer.getByRole('button', { name: '복사', exact: true });
    await copy.focus();
    await observer.keyboard.press('Enter');
    assert.equal(await observer.evaluate(() => navigator.clipboard.readText()), '전용');
    assert.equal(await copy.isHidden(), true);
    await noEditor(observer);
  } finally {
    await observerCdp.detach();
    await observer.close();
  }
  console.log('Mobile terminal selection: Korean, both drag directions, release snapshot, copy and fallback, focus, gestures, resize and pane cleanup');
}
