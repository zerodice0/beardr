import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';
import type { DemoInput } from '../src/fake-transport.ts';

declare global { interface Window { demoInputs: DemoInput[] } }
const root = fileURLToPath(new URL('../', import.meta.url));
const evidence = fileURLToPath(new URL('../../spike/output/phase1/', import.meta.url));
const server = await createServer({ root, server: { host: '127.0.0.1', port: 0 } });

async function ready(page: Page) {
  await page.getByText('재생 중', { exact: true }).waitFor();
  await page.locator('#terminal canvas').first().waitFor();
  await page.waitForFunction(() => document.querySelector('#dimensions')?.textContent?.includes('×'));
}
function key(page: Page, name: string) { return page.locator('#keybar').getByRole('button', { name, exact: true }); }

try {
  await server.listen();
  const address = server.httpServer?.address();
  if (typeof address !== 'object' || !address) throw new Error('Vite did not start');
  const origin = `http://127.0.0.1:${address.port}`;
  await mkdir(evidence, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true,
    args: process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [],
  });
  try {
    const desktop = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    const errors: string[] = [];
    desktop.on('pageerror', error => errors.push(error.message));
    await desktop.goto(origin);
    await ready(desktop);
    await desktop.waitForFunction(() => document.querySelector('#keybar button[aria-label="생각 수준"]')?.getAttribute('aria-disabled') === 'false');
    console.log('Renderer:', await desktop.evaluate(() => {
      const gl = document.createElement('canvas').getContext('webgl');
      const info = gl?.getExtension('WEBGL_debug_renderer_info');
      return gl && info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : 'unavailable';
    }));
    const fixture = await desktop.evaluate(async path => (await import(path)).checkFixture(), '/tests/fixture-browser.ts');
    console.log('herdr fixture:', JSON.stringify(fixture));
    await desktop.screenshot({ path: `${evidence}desktop.png` });

    // Use the same application with a recording FakeTransport; the production
    // entry does not expose a global or add test events to the application.
    await desktop.route('**/src/demo.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { start, showStartupError } from '/src/main.ts';
      window.demoInputs = [];
      start(new FakeTransport(input => window.demoInputs.push(input))).catch(showStartupError);` }));
    await desktop.reload();
    await ready(desktop);
    await key(desktop, '생각 수준').click();
    await desktop.getByRole('button', { name: 'pi · 키 변경', exact: true }).click();
    await ready(desktop);
    await key(desktop, '생각 수준').click();
    await desktop.getByRole('button', { name: 'pi · 빈 목록', exact: true }).click();
    await ready(desktop);
    await desktop.waitForFunction(() => document.querySelector('#keybar button[aria-label="생각 수준"]')?.textContent?.includes('보낼 수 없음'));
    await key(desktop, '생각 수준').focus();
    await desktop.keyboard.press('Enter');
    await desktop.getByText(/호스트 키 설정에서 이 동작을 빈 목록으로/).last().waitFor();
    const logical = () => desktop.evaluate(() => window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []));
    assert.deepEqual(await logical(), ['shift+tab', 'ctrl+shift+x']);

    const shell = desktop.getByRole('button', { name: '셸', exact: true });
    await shell.click();
    await ready(desktop);
    await key(desktop, 'Ctrl').click();
    await key(desktop, '위').click();
    await key(desktop, '^C').click();
    assert.deepEqual((await logical()).slice(-2), ['ctrl+up', 'ctrl+c']);
    assert.equal(await key(desktop, 'Ctrl').getAttribute('aria-pressed'), 'true');
    await key(desktop, 'Ctrl').click();
    const arrow = await key(desktop, '위').boundingBox();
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
    const opener = desktop.getByRole('button', { name: '키 바 편집', exact: true });
    assert.equal(await opener.evaluate(el => document.activeElement === el), true);
    await opener.click();
    const dialog = desktop.getByRole('dialog');
    await dialog.waitFor();
    await dialog.getByLabel('키 또는 조합').fill('Ctrl+W');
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
    const shellKeys = () => desktop.locator('#keybar button').evaluateAll(elements => elements.map(item => item.getAttribute('aria-label')));
    const saved = await shellKeys();
    assert.equal(saved[0], '탭 이름');
    assert.equal(saved.at(-2), '단어 지우기');
    assert.ok(!saved.includes('Esc'));
    await desktop.reload();
    await ready(desktop);
    await shell.click();
    assert.deepEqual(await shellKeys(), saved);
    await opener.click();
    await dialog.getByRole('button', { name: '기본값으로 되돌리기' }).click();
    await dialog.getByRole('button', { name: '닫기', exact: true }).click();
    assert.equal((await shellKeys())[0], 'Esc');
    assert.ok(!(await shellKeys()).includes('단어 지우기'));
    for (const profile of ['Claude Code', 'Codex']) {
      await desktop.getByRole('button', { name: profile, exact: true }).click();
      await key(desktop, 'Shift+Tab').waitFor();
      assert.equal(await desktop.locator('#profile').textContent(), profile);
    }
    assert.deepEqual(errors, []);
    await desktop.close();

    const phone = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
    await phone.goto(origin);
    await ready(phone);
    await phone.waitForFunction(() => document.querySelector('#keybar button[aria-label="생각 수준"]')?.getAttribute('aria-disabled') === 'false');
    await phone.screenshot({ path: `${evidence}phone-390x844.png` });
    assert.equal(await phone.evaluate(() => document.documentElement.scrollWidth), 390);
    const chooser = phone.getByRole('button', { name: 'pane 목록' });
    await chooser.tap();
    assert.equal(await chooser.getAttribute('aria-expanded'), 'true');
    await phone.getByRole('button', { name: '셸', exact: true }).tap();
    assert.equal(await chooser.getAttribute('aria-expanded'), 'false');
    assert.equal(await phone.locator('#profile').textContent(), '셸과 기타');
    console.log('Browser checks passed: routes, modifiers, repeat, drag, editing, reload, reset and mobile layout');
  } finally { await browser.close(); }
} finally { await server.close(); }
