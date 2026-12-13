import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import type { HostStatus, PaneInfo } from '../src/transport.ts';
import { withGateway } from './gateway-fixture.ts';

const evidence = fileURLToPath(new URL('../../spike/output/sidebar-v2/impl-web/', import.meta.url));

await withGateway(evidence, async ({ origin, root, herdr, rpc }) => {
  const initial = JSON.parse(herdr('api', 'snapshot')).result.snapshot;
  herdr('tab', 'rename', initial.tabs[0].tab_id, '첫 번째 탭');
  herdr('pane', 'split', '--pane', initial.focused_pane_id, '--direction', 'right');
  herdr('tab', 'create', '--workspace', initial.workspaces[0].workspace_id, '--label', '두 번째 탭', '--no-focus');
  const tabs = JSON.parse(herdr('api', 'snapshot')).result.snapshot;
  const secondTab = tabs.tabs.find((tab: { label: string }) => tab.label === '두 번째 탭');
  const secondPane = tabs.panes.find((pane: { tab_id: string }) => pane.tab_id === secondTab.tab_id);
  herdr('pane', 'run', secondPane.pane_id, 'sleep 120');
  const repo = join(root, 'checkout');
  const linked = join(root, 'linked');
  const git = (...args: string[]) => execFileSync('git', args, { env: { ...process.env, HOME: root, GIT_CONFIG_NOSYSTEM: '1' }, stdio: 'pipe', timeout: 5000 });
  git('init', repo);
  git('-C', repo, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '--allow-empty', '-m', 'Initial');
  git('-C', repo, 'worktree', 'add', '-b', 'sidebar-fixture', linked);
  const parentLabel = '작업 공간 이름이 길어도 상태 기호와 겹치지 않고 한 줄에서 말줄임하는 예시입니다';
  const linkedLabel = '사이드바 worktree';
  herdr('worktree', 'open', '--cwd', repo, '--path', linked, '--label', linkedLabel, '--no-focus');
  const workspaces = JSON.parse(herdr('api', 'snapshot')).result.snapshot.workspaces as { workspace_id: string; worktree?: { is_linked_worktree: boolean }; }[];
  const checkout = workspaces.find(workspace => workspace.worktree?.is_linked_worktree === false);
  assert.ok(checkout, JSON.stringify(workspaces));
  herdr('workspace', 'rename', checkout.workspace_id, parentLabel);
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true,
    args: [...(process.platform === 'linux' ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : []), '--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1'] });
  try {
    const url = `https://owner.${origin}/`;
    for (const phone of [false, true]) {
      const name = phone ? 'phone-fold8' : 'desktop';
      const page = await browser.newPage({ ignoreHTTPSErrors: true, hasTouch: phone, isMobile: phone,
        viewport: phone ? { width: 416, height: 658 } : { width: 1280, height: 800 }, deviceScaleFactor: phone ? 3 : 2 });
      try {
        // Add an unavailable host for layout evidence without contacting an SSH host.
        const hosts: HostStatus[] = [
          { id: 'local', label: 'Isolated test PC', platform: 'linux', status: 'local', stale: false, updatedAt: null },
          { id: 'ssh:fixture', label: '공유 테스트 머신', platform: null, status: 'unavailable', stale: true, updatedAt: null },
        ];
        await page.addInitScript(fixture => {
          const fetch = window.fetch.bind(window);
          window.fetch = async (...args) => {
            const response = await fetch(...args);
            if (new URL(response.url).pathname !== '/api/catalog' || !response.ok) return response;
            return Response.json({ ...await response.json(), hosts: fixture });
          };
        }, hosts);
        const list = page.waitForResponse('**/api/catalog');
        await page.goto(url);
        const panes = (await (await list).json()).panes as PaneInfo[];
        assert.equal(panes.filter(pane => pane.workspace.id === initial.workspaces[0].workspace_id).length, 3);
        const parent = panes.find(pane => pane.workspace.label === parentLabel)!;
        const worktree = panes.find(pane => pane.workspace.label === linkedLabel)!;
        assert.ok(parent.workspace.worktree && !parent.workspace.worktree.isLinkedWorktree);
        assert.ok(worktree.workspace.worktree?.isLinkedWorktree);
        assert.equal(parent.workspace.worktree.repoKey, worktree.workspace.worktree.repoKey);
        const row = (id: string) => page.locator(`button[data-pane-id="${id}"]`);
        const screenshot = (kind: string) => page.screenshot({ path: join(evidence, `${name}-${kind}.png`), animations: 'disabled' });
        const sheet = page.locator('.pane-close-sheet[open]');
        const commands: string[] = [];
        page.on('request', request => {
          if (request.method() === 'POST' && new URL(request.url()).pathname === '/api/herdr/command') commands.push(request.postData() ?? '');
        });
        async function longPress(id: string) {
          const touch = await page.context().newCDPSession(page);
          const box = (await row(id).boundingBox())!;
          try {
            await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
            try { await sheet.waitFor(); }
            finally { await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); }
          } finally { await touch.detach(); }
          assert.ok(await sheet.isVisible(), 'Releasing the long press must not activate a sheet button');
          assert.deepEqual(commands, []);
        }
        await page.locator('#connection-indicator[data-ready="true"]').waitFor();
        if (phone) await page.locator('#pane-menu').click();
        await row(parent.paneId).locator('.choice-name').waitFor();
        assert.ok(await row(parent.paneId).locator('.choice-name').evaluate(node => node.scrollWidth > node.clientWidth));
        await row(worktree.paneId).locator('.choice-summary svg').waitFor();
        await page.locator('.host[data-unavailable]').getByText(/연결 불가/).waitFor();
        assert.match(await row(parent.paneId).locator('.choice-summary').textContent() ?? '', /셸/);
        assert.equal(await row(parent.paneId).getAttribute('aria-haspopup'), null);
        await screenshot('sidebar');
        if (!phone) {
          assert.equal((await page.locator('#pane-rail').boundingBox())?.width, 280);
          const cdp = await page.context().newCDPSession(page);
          try {
            await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true });
            assert.ok(await page.evaluate(() => matchMedia('(pointer: coarse)').matches));
            assert.ok((await row(parent.paneId).boundingBox())!.height >= 44);
          } finally {
            await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: false });
            await cdp.detach();
          }
          await row(parent.paneId).click();
          await page.locator('#pane-chips').waitFor({ state: 'hidden' });
          await row(parent.paneId).press('Shift+F10');
          const worktreeSheet = page.locator('.pane-close-sheet[open]');
          await worktreeSheet.getByRole('button', { name: /^탭 닫기/ }).click();
          const result = page.waitForResponse(response => new URL(response.url()).pathname === '/api/close');
          await page.locator('.pane-close-confirm[open]').getByRole('button', { name: '탭 닫기' }).click();
          const refused = await result;
          assert.equal(refused.status(), 409);
          assert.equal((await refused.json()).error.code, 'close_requires_herdr');
          await assert.rejects(rpc('tab.close', { tab_id: parent.tab.id }), /closing this tab would close a worktree group/);
          const snapshot = JSON.parse(herdr('api', 'snapshot')).result.snapshot;
          assert.ok(snapshot.workspaces.some((workspace: { workspace_id: string }) => workspace.workspace_id === worktree.workspace.id));
          assert.ok(snapshot.tabs.some((tab: { tab_id: string }) => tab.tab_id === parent.tab.id));
        } else {
          await row(parent.paneId).tap();
          await page.locator('#pane-chips').waitFor({ state: 'hidden' });
          await page.locator('#pane-menu').click();
          await longPress(parent.paneId);
          await sheet.getByRole('button', { name: /^pane 닫기/ }).waitFor();
          await sheet.getByRole('button', { name: '취소' }).tap();
          assert.ok(!await sheet.isVisible());
          assert.equal(JSON.parse(herdr('api', 'snapshot')).result.snapshot.panes.length, panes.length);
        }
        const second = panes.find(pane => pane.tab.label === '두 번째 탭')!;
        if (phone) await longPress(second.paneId);
        else await row(second.paneId).click({ button: 'right' });
        await sheet.getByText(/sleep 종료/).waitFor();
        await screenshot('sheet');
        await sheet.getByRole('button', { name: /^탭 닫기/ }).click();
        const confirm = page.locator('.pane-close-confirm[open]');
        await confirm.locator('.close-program').getByText('sleep', { exact: true }).waitFor();
        assert.doesNotMatch(await confirm.locator('#pane-close-warning').textContent() ?? '', /모두/);
        await screenshot('confirm-tab');
        await confirm.getByRole('button', { name: '취소' }).click();
        const first = panes.find(pane => pane.tab.label === '첫 번째 탭')!;
        await row(first.paneId).click();
        const chip = page.locator('.chip-close');
        const chipBox = await chip.boundingBox();
        assert.ok(chipBox && chipBox.width >= 44 && chipBox.height >= 44);
        const heights = await page.locator('#pane-chips li').evaluateAll(items => items.map(item => item.getBoundingClientRect().height));
        assert.equal(new Set(heights).size, 1);
        await screenshot('chip-close');
        await chip.click();
        await confirm.locator('#pane-close-warning strong').getByText('bash', { exact: true }).waitFor();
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
        // Leave time for identity lookups from the refresh and reattach after closing the pane.
        await pause(1200);
        await row(second.paneId).press('Shift+F10');
        await sheet.getByRole('button', { name: /^탭 닫기/ }).click();
        const tabClosed = close();
        await confirm.getByRole('button', { name: '탭 닫기' }).click();
        assert.equal((await tabClosed).status(), 204);
        await row(second.paneId).waitFor({ state: 'detached' });
        const snapshot = JSON.parse(herdr('api', 'snapshot')).result.snapshot;
        assert.equal(snapshot.panes.length, 3);
        assert.equal(snapshot.tabs.length, 3);
        assert.ok(snapshot.panes.some((pane: { pane_id: string }) => pane.pane_id === successor.paneId));
        assert.ok(!snapshot.panes.some((pane: { pane_id: string }) => pane.pane_id === first.paneId));
        await page.locator('#pane-chips').waitFor({ state: 'hidden' });
      } finally { await page.close(); }
    }
    console.log('close: worktree group refused by herdr and gateway; real foreground process shown; pane and tab closed; desktop and phone evidence saved');
  } finally { await browser.close(); }
});
