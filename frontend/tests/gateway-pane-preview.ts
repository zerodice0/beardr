import assert from 'node:assert/strict';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import { withGateway } from './gateway-fixture.ts';

// Real herdr (isolated named session) behind the real gateway: the preview reads a pane's screen
// without moving focus or changing any pane's size.
const evidence = fileURLToPath(new URL('../../spike/output/pane-preview/', import.meta.url));
type Pane = { pane_id: string; terminal_id: string };

async function until(condition: () => Promise<boolean>, message: string) {
  const end = Date.now() + 12_000;
  do { if (await condition()) return; await pause(150); } while (Date.now() < end);
  assert.fail(message);
}

const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
  args: ['--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1'] });
try {
  await withGateway(evidence, async ({ herdr, rpc, origin }) => {
    const snapshot = (): { focused_pane_id: string; panes: Pane[] } => JSON.parse(herdr('api', 'snapshot')).result.snapshot;
    const first = snapshot().panes[0];
    const ids = new Set(snapshot().panes.map(p => p.pane_id));
    herdr('pane', 'split', '--pane', first.pane_id, '--direction', 'right', '--no-focus');
    const second = snapshot().panes.find(p => !ids.has(p.pane_id))!;
    const layout = async () => JSON.stringify(await rpc('pane.layout', { pane_id: first.pane_id }));
    const before = await layout();
    assert.equal(snapshot().focused_pane_id, first.pane_id);

    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    try {
      const url = `https://owner.${origin}/preview-test`;
      await page.route(url, route => route.fulfill({ contentType: 'text/html', body: '<!doctype html>' }));
      await page.goto(url);
      const preview = async (pane: Pane) => {
        await pause(160);
        return page.evaluate(async path => {
          const response = await fetch(path);
          return { status: response.status, body: await response.json() };
        }, `/api/pane/preview?${new URLSearchParams({ hostId: 'local', paneId: pane.pane_id, terminalId: pane.terminal_id })}`);
      };
      await rpc('pane.send_text', { pane_id: second.pane_id, text: 'echo preview-marker-$((6*7))' });
      await rpc('pane.send_keys', { pane_id: second.pane_id, keys: ['enter'] });
      let shown: { text: string } | undefined;
      await until(async () => {
        const result = await preview(second);
        assert.equal(result.status, 200, JSON.stringify(result.body));
        shown = result.body;
        return shown!.text.split('\n').includes('preview-marker-42');
      }, 'preview never showed the command output');
      assert.ok(shown!.text.length <= 4096 && shown!.text.split('\n').length <= 12);

      await rpc('pane.send_text', { pane_id: second.pane_id, text: 'echo second-run' });
      await rpc('pane.send_keys', { pane_id: second.pane_id, keys: ['enter'] });
      await until(async () => {
        const result = await preview(second);
        return result.status === 200 && result.body.text.includes('second-run');
      }, 'a changed screen was not shown');

      const reused = await preview({ ...second, terminal_id: first.terminal_id });
      assert.equal(reused.status, 409);
      assert.equal((await preview({ pane_id: 'w9:p9', terminal_id: 'nope' })).status, 404);

      // Reading never moves focus, resizes a pane or attaches.
      assert.equal(snapshot().focused_pane_id, first.pane_id);
      assert.equal(await layout(), before);
    } finally { await page.close(); }
    console.log('pane preview: real pane.read, changed screen, stale pane ID, focus and layout kept');
  });
} finally { await browser.close(); }
