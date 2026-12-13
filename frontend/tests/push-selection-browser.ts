import assert from 'node:assert/strict';
import type { Browser } from 'playwright';

declare global { interface Window { finishPaneRefresh: () => void } }

export async function checkPushSelection(browser: Browser, origin: string) {
  // A missing push target needs a fresh catalog. Hold the reply until the user
  // switches panes, reselects the active pane, or leaves the choice to the push.
  for (const choice of ['p2', 'p1', undefined]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    try {
      await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'text/javascript', body: `
        import { FakeTransport } from '/src/fake-transport.ts';
        import { start } from '/src/main.ts';
        import { graphicsPreference } from '/src/terminal-graphics.ts';
        class PushTransport extends FakeTransport {
          reads = 0;
          async listPanes() {
            const panes = (await super.listPanes()).filter(pane => pane.host.id === 'local');
            if (++this.reads === 1) return panes.filter(pane => pane.paneId !== 'p3');
            if (this.reads === 2) await new Promise(resolve => { window.finishPaneRefresh = resolve; });
            return panes;
          }
        }
        localStorage.setItem(graphicsPreference, 'false');
        document.getElementById('access-screen').hidden = true;
        for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
        await start(new PushTransport());` }));
      await page.goto(`${origin}/?push-machine=local&push-pane=p3`);
      const current = () => page.locator('.pane-choice[aria-current="true"]').getAttribute('data-pane-id');
      await page.waitForFunction(() => typeof window.finishPaneRefresh === 'function');
      assert.equal(await current(), 'p1');
      if (choice) {
        await page.locator(`.pane-choice[data-pane-id="${choice}"]`).click();
        assert.equal(await current(), choice);
      }
      await page.evaluate(() => window.finishPaneRefresh());
      await page.locator('.pane-choice[data-pane-id="p3"]').waitFor();
      assert.equal(await current(), choice ?? 'p3');
      assert.deepEqual(await page.evaluate(() => JSON.parse(localStorage.getItem('beardr.last-pane.v1')!)),
        { machineId: 'local', paneId: choice ?? 'p3' });

      if (choice) {
        // A later notification for the same target is a new request.
        await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
        await page.evaluate(() => {
          navigator.serviceWorker.dispatchEvent(new MessageEvent('message', {
            source: navigator.serviceWorker.controller, data: { type: 'select-pane', machineId: 'local', paneId: 'p3' },
          }));
        });
        assert.equal(await current(), 'p3');
      }
    } finally { await page.close(); }
  }
}
