import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import { createServer } from 'vite';

// Standalone check: blocked agents are reached in attention order and the original pane is restorable.
const root = fileURLToPath(new URL('../', import.meta.url));
const server = await createServer({ root, server: { host: '127.0.0.1', port: 0 } });
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true,
  args: process.platform === 'linux' ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist'] : [] });
try {
  await server.listen();
  const address = server.httpServer?.address();
  if (typeof address !== 'object' || !address) throw new Error('Vite did not start');
  const origin = `http://127.0.0.1:${address.port}`;
  for (const mobile of [false, true]) {
    const page = await browser.newPage({ viewport: mobile ? { width: 390, height: 844 } : { width: 1440, height: 900 },
      isMobile: mobile, hasTouch: mobile });
    try {
      await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
        import { FakeTransport } from '/src/fake-transport.ts';
        import { start, showStartupError } from '/src/main.ts';
        class AttentionTransport extends FakeTransport {
          async listPanes() {
            // The remote pi agent is blocked too: one waiting agent on each machine.
            return (await super.listPanes()).map(pane => pane.host.id === 'review' ? { ...pane, agentStatus: 'blocked', stateChangeSeq: 2 } : pane);
          }
          attach(host, terminal, ...rest) {
            window.attached = { host, terminal };
            return super.attach(host, terminal, ...rest);
          }
        }
        for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
        document.getElementById('access-screen').hidden = true;
        start(new AttentionTransport(), { demo: true }).catch(showStartupError);` }));
      await page.goto(origin);
      await page.locator('#connection-indicator[data-ready="true"]').waitFor();
      const next = page.locator('#attention-next');
      const back = page.locator('#attention-back');
      const title = () => page.locator('#pane-title').textContent();
      assert.equal(await title(), '🟧 [메인] orange-beaver');
      assert.equal(await next.isVisible(), true);
      assert.equal(await next.textContent(), '응답 필요 2');
      assert.equal(await back.isHidden(), true);

      await next.click();
      await page.waitForFunction(() => document.querySelector('#pane-title')?.textContent === 'Codex');
      assert.equal(await back.isVisible(), true);
      assert.equal(await next.textContent(), '응답 필요 1');
      await next.click();
      await page.waitForFunction(() => document.querySelector('#pane-title')?.textContent === 'pi · 키 변경');
      assert.deepEqual(await page.evaluate(() => Reflect.get(window, 'attached')), { host: 'review', terminal: 'vt-p1' });
      assert.equal(await next.textContent(), '응답 필요 1');
      await next.click();
      await page.waitForFunction(() => document.querySelector('#pane-title')?.textContent === 'Codex');

      await back.click();
      await page.waitForFunction(() => document.querySelector('#pane-title')?.textContent === '🟧 [메인] orange-beaver');
      assert.equal(await back.isHidden(), true);

      // Choosing another pane by hand ends the return path; the next jump starts from there.
      await next.click();
      await page.waitForFunction(() => document.querySelector('#pane-title')?.textContent === 'Codex');
      if (mobile) await page.locator('#pane-menu').click();
      await page.locator('#open-agent-picker').click();
      const picker = page.getByRole('dialog', { name: '에이전트 선택' });
      await picker.locator('.agent-picker-row', { hasText: 'Claude Code' }).click();
      await page.waitForFunction(() => document.querySelector('#pane-title')?.textContent === 'Claude Code');
      assert.equal(await back.isHidden(), true);
      assert.equal(await next.textContent(), '응답 필요 2');
    } finally { await page.close(); }
  }
  console.log('Attention return: jump order, chained jumps, return to origin, return path cleared by manual selection (desktop/mobile)');
} finally {
  await browser.close();
  await server.close();
}
