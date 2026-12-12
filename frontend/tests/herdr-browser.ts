import assert from 'node:assert/strict';
import type { Browser } from 'playwright';
import { closeSettings, openSettings } from './sidebar-browser.ts';

export async function checkHerdrControls(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    // Replace only the test page's entry point. No real gateway or production demo hooks are needed.
    await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'text/javascript', body: `
      import { start } from '/src/main.ts';
      import { FakeTransport } from '/src/fake-transport.ts';
      window.demoInputs = [];
      const transport = new FakeTransport(input => window.demoInputs.push(input));
      transport.readHerdrKeys = async () => ({source: 'config', prefix: {mods: ['ctrl'], key: 'p'},
        commands: [{command: 'split-right', key: 'v', mods: [], prefix: true},
          {command: 'goto', key: 'g', mods: ['ctrl'], prefix: true}], unsupported: []});
      transport.herdrCommand = async request => {
        document.body.dataset.calls = String(Number(document.body.dataset.calls || 0) + 1);
        document.body.dataset.request = JSON.stringify(request);
        return {pane: null, reason: 'no_neighbor'};
      };
      document.querySelector('#access-screen').hidden = true;
      document.querySelector('#workbench').hidden = document.querySelector('#pane-toggle').hidden = false;
      await start(transport, {});
    ` }));
    await page.goto(origin);
    await page.locator('#connection-indicator[data-ready="true"]').waitFor();
    const key = page.locator('#keybar button[aria-label="herdr"]');
    const editor = page.locator('#terminal textarea');
    const guide = page.locator('#herdr-guide');
    const prefix = () => editor.press('Control+p');
    await prefix();
    assert.equal(await guide.isVisible(), false);
    await key.tap();
    await guide.locator('[data-command="split-down"]').tap();
    await guide.waitFor({ state: 'hidden' });
    assert.deepEqual(JSON.parse((await page.locator('body').getAttribute('data-request'))!), {
      command: 'split', direction: 'down', hostId: 'local', workspaceId: 'beardr', paneId: 'p1', terminalId: 'vt-p1',
    });
    await openSettings(page);
    const enabled = page.locator('#herdr-shortcuts');
    assert.equal(await enabled.isChecked(), false);
    await enabled.check();
    await closeSettings(page);
    await page.locator('#toggle-keybar').tap();
    await prefix();
    await guide.waitFor();
    assert.ok(await guide.evaluate(node => node.clientHeight >= 44 && node.clientWidth <= innerWidth));
    await page.keyboard.press('Escape');
    await guide.waitFor({ state: 'hidden' });
    assert.ok(await page.locator('#key-strip').isHidden());
    await prefix();
    await page.keyboard.press('Control+p');
    await page.waitForFunction(() => window.demoInputs.some(input => input.kind === 'logical' && input.keys[0] === 'ctrl+p'));
    await prefix();
    await page.keyboard.press('q');
    await page.locator('#key-notice').filter({ hasText: '지원하지 않는' }).waitFor();
    await prefix();
    await page.keyboard.press('Control+g');
    await page.locator('#agent-picker[open]').waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('body').getAttribute('data-calls'), '1');
    await page.locator('#pane-menu').tap();
    const row = page.locator('#pane-tree [data-pane-id="p1"]').first();
    await row.press('Shift+F10');
    const add = page.locator('.pane-close-sheet[open] .pane-add button');
    await add.first().waitFor();
    assert.deepEqual(await add.allTextContents(), ['새 탭', '오른쪽에 패널 추가', '아래에 패널 추가']);
    await page.keyboard.press('Escape');
    await page.locator('.new-tab').first().tap();
    assert.equal(await page.locator('body').getAttribute('data-calls'), '2');
    assert.deepEqual(errors, []);
    console.log('herdr controls: touch, keyboard opt-in, collapsed bar, cancel, literal prefix, picker and add-only menus');
  } finally { await page.close(); }
}
