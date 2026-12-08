import assert from 'node:assert/strict';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import type { PaneInfo } from '../src/transport.ts';
import { withGateway } from './gateway-fixture.ts';

const evidence = fileURLToPath(new URL('../../spike/output/sidebar-v2/impl-web/', import.meta.url));

await withGateway(evidence, async ({ origin, herdr }) => {
  const initial = JSON.parse(herdr('api', 'snapshot')).result.snapshot;
  herdr('tab', 'rename', initial.tabs[0].tab_id, '첫 번째 탭');
  herdr('pane', 'split', '--pane', initial.focused_pane_id, '--direction', 'right');
  herdr('tab', 'create', '--workspace', initial.workspaces[0].workspace_id, '--label', '두 번째 탭', '--no-focus');
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true,
    args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1'] });
  try {
    const url = `https://owner.${origin}/`;
    for (const phone of [false, true]) {
      const name = phone ? 'phone-fold8' : 'desktop';
      const page = await browser.newPage({ ignoreHTTPSErrors: true, hasTouch: phone, isMobile: phone,
        viewport: phone ? { width: 416, height: 658 } : { width: 1280, height: 800 }, deviceScaleFactor: phone ? 3 : 2 });
      try {
        const list = page.waitForResponse('**/api/panes');
        await page.goto(url);
        const panes = await (await list).json() as PaneInfo[];
        assert.equal(panes.length, 3);
        const row = (id: string) => page.locator(`button[data-pane-id="${id}"]`);
        const screenshot = (kind: string) => page.screenshot({ path: join(evidence, `${name}-${kind}.png`), animations: 'disabled' });
        if (phone) await page.locator('#pane-menu').click();
        await row(panes[0]!.paneId).waitFor();
        await screenshot('sidebar');
        const second = panes.find(pane => pane.tab.label === '두 번째 탭')!;
        if (phone) {
          const touch = await page.context().newCDPSession(page);
          const box = (await row(second.paneId).boundingBox())!;
          await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
          try { await page.locator('.pane-close-sheet[open]').waitFor(); }
          finally { await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); }
        } else await row(second.paneId).click({ button: 'right' });
        const sheet = page.locator('.pane-close-sheet[open]');
        await sheet.waitFor();
        await screenshot('sheet');
        await sheet.getByRole('button', { name: /^탭 닫기/ }).click();
        const confirm = page.locator('.pane-close-confirm[open]');
        await confirm.waitFor();
        await screenshot('confirm-tab');
        await confirm.getByRole('button', { name: '취소' }).click();
        const first = panes.find(pane => pane.tab.label === '첫 번째 탭')!;
        await row(first.paneId).click();
        const chip = page.locator('.chip-close');
        const chipBox = await chip.boundingBox();
        assert.ok(chipBox && chipBox.width >= 44 && chipBox.height >= 44);
        await chip.click();
        await confirm.waitFor();
        await screenshot('confirm-pane');
        if (!phone) {
          await confirm.getByRole('button', { name: '취소' }).click();
          continue;
        }
        const close = () => page.waitForResponse(response => new URL(response.url()).pathname === '/api/close');
        const paneClosed = close();
        await confirm.getByRole('button', { name: 'pane 닫기' }).click();
        assert.equal((await paneClosed).status(), 204);
        await page.locator('#pane-menu').click();
        await row(first.paneId).waitFor({ state: 'detached' });
        const successor = panes.find(pane => pane.tab.id === first.tab.id && pane.paneId !== first.paneId)!;
        await page.locator(`button[data-pane-id="${successor.paneId}"][aria-current="true"]`).waitFor();
        await row(second.paneId).press('Shift+F10');
        await sheet.getByRole('button', { name: /^탭 닫기/ }).click();
        const tabClosed = close();
        await confirm.getByRole('button', { name: '탭 닫기' }).click();
        assert.equal((await tabClosed).status(), 204);
        await row(second.paneId).waitFor({ state: 'detached' });
        const snapshot = JSON.parse(herdr('api', 'snapshot')).result.snapshot;
        assert.equal(snapshot.panes.length, 1);
        assert.equal(snapshot.tabs.length, 1);
        assert.notEqual(snapshot.panes[0].pane_id, first.paneId);
      } finally { await page.close(); }
    }
    console.log('close: isolated herdr pane and tab closed; desktop and phone evidence saved');
  } finally { await browser.close(); }
});
