import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';

declare global { interface Window { searches: unknown[]; scrolls: unknown[]; setSearchWriter(allowed: boolean): void } }
const root = fileURLToPath(new URL('../', import.meta.url));
const server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, logLevel: 'error' });

// The demo transport with a scripted search and, for the writer case, a recording scroll.
function demo(page: Page, writer: boolean) {
  return page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
    import { FakeTransport } from '/src/fake-transport.ts';
    import { start, showStartupError } from '/src/main.ts';
    window.searches = [];
    window.scrolls = [];
    for (const id of ['workbench', 'pane-toggle', 'demo-badge']) document.getElementById(id).hidden = false;
    document.getElementById('access-screen').hidden = true;
    const transport = new FakeTransport();
    transport.searchOutput = async request => {
      window.searches.push(request);
      const scroll = { offsetFromBottom: 0, maxOffsetFromBottom: 90, viewportRows: 40 };
      if (request.source === 'viewport') {
        return { source: 'viewport', matches: [{ row: 19, text: 'build finished: needle' }], total: 1, searchedRows: 40, complete: true, maxRows: 1000, scroll };
      }
      return { source: 'scrollback', total: 2, searchedRows: 1000, complete: false, maxRows: 1000, scroll, matches: [
        { row: 990, text: 'build finished: needle', fromBottom: 9, offsetFromBottom: 0 },
        { row: 12, text: 'old needle line', fromBottom: 987, offsetFromBottom: 90 },
      ] };
    };
    const attach = transport.attach.bind(transport);
    transport.attach = (...args) => {
      const stream = attach(...args);
      const scroll = async request => { window.scrolls.push(request); return request.action === 'to' ? request.offsetFromBottom : 0; };
      window.setSearchWriter = allowed => {
        stream.scroll = allowed ? scroll : undefined;
        transport.onAccessChanged?.();
      };
      if (${writer}) stream.scroll = scroll;
      return stream;
    };
    start(transport, { demo: true }).catch(showStartupError);` }));
}

async function ready(page: Page) {
  await page.locator('#connection-indicator[data-ready="true"]').waitFor();
  await page.locator('#terminal canvas').first().waitFor();
}

const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true });
try {
  await server.listen();
  const bound = server.httpServer?.address();
  assert.ok(bound && typeof bound === 'object');
  const address = `http://127.0.0.1:${bound.port}/`;
  {
    const page = await browser.newPage({ viewport: { width: 390, height: 780 } });
    await demo(page, true);
    await page.goto(address);
    await ready(page);
    await page.locator('#search-open').click();
    assert.equal(await page.locator('#search-dialog').evaluate(dialog => (dialog as HTMLDialogElement).open), true);
    await page.locator('#search-input').fill('   ');
    await page.locator('#search-form button[type="submit"]').click();
    assert.match(await page.locator('#search-status').textContent() ?? '', /검색어를 입력/);
    assert.equal(await page.evaluate(() => window.searches.length), 0);
    await page.locator('#search-input').fill('needle');
    await page.keyboard.press('Enter');
    await page.locator('.search-hit').first().waitFor();
    assert.match(await page.locator('#search-status').textContent() ?? '', /최근 1000줄에서 2건.*오래된 출력/);
    assert.deepEqual(await page.locator('.search-hit').allTextContents(),
      ['맨 아래에서 9줄 위build finished: needle', '맨 아래에서 987줄 위old needle line']);
    await page.locator('.search-hit').nth(1).click();
    await page.waitForFunction(() => window.searches.length === 2);
    assert.deepEqual(await page.evaluate(() => window.scrolls.filter(request => (request as { action: string }).action === 'to')),
      [{ action: 'to', offsetFromBottom: 90 }]);
    const [first, second] = await page.evaluate(() => window.searches as { hostId: string; terminalId: string; query: string; source?: string }[]);
    assert.deepEqual(first, { hostId: first!.hostId, terminalId: first!.terminalId, query: 'needle' });
    assert.deepEqual(second, { ...first, source: 'viewport' });
    assert.equal(await page.locator('#search-dialog').evaluate(dialog => (dialog as HTMLDialogElement).open), false);
    // The scripted viewport only ever shows the newest result's line, so the oldest is unconfirmed.
    const notice = page.locator('#key-notice');
    await page.waitForFunction(() => /찾지 못했습니다/.test(document.getElementById('key-notice')?.textContent ?? ''));
    assert.match(await notice.textContent() ?? '', /이동했지만 그 줄을 화면에서 찾지 못했습니다/);
    await page.locator('#search-open').click();
    await page.locator('#search-input').fill('needle');
    await page.keyboard.press('Enter');
    await page.locator('.search-hit').first().waitFor();
    await page.locator('.search-hit').first().click();
    await page.waitForFunction(() => /20번째 줄/.test(document.getElementById('key-notice')?.textContent ?? ''));
    assert.match(await notice.textContent() ?? '', /검색 결과로 이동했습니다\. 화면 위에서 20번째 줄입니다\./);
    await page.close();
  }
  {
    const page = await browser.newPage({ viewport: { width: 390, height: 780 } });
    await demo(page, false);
    await page.goto(address);
    await ready(page);
    await page.locator('#search-open').click();
    await page.locator('#search-input').fill('needle');
    await page.keyboard.press('Enter');
    await page.locator('.search-hit').first().waitFor();
    assert.match(await page.locator('#search-status').textContent() ?? '', /입력권이 없어 화면을 움직일 수 없습니다/);
    assert.deepEqual(await page.locator('.search-hit').evaluateAll(buttons => buttons.map(button => (button as HTMLButtonElement).disabled)), [true, true]);
    assert.equal(await page.evaluate(() => window.scrolls.length), 0);
    await page.evaluate(() => window.setSearchWriter(true));
    const first = page.locator('.search-hit').first();
    assert.ok(await first.isEnabled());
    assert.doesNotMatch(await page.locator('#search-status').innerText(), /입력권/);
    await first.focus();
    await page.evaluate(() => window.setSearchWriter(false));
    assert.ok(await first.isDisabled());
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'search-input');
    assert.match(await page.locator('#search-status').innerText(), /입력권/);
    assert.equal(await page.evaluate(() => window.searches.length), 1);
    await page.close();
  }
  console.log('output search browser checks passed');
} finally {
  await browser.close();
  await server.close();
}
