import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Browser, Page } from 'playwright';

export async function openSettings(page: Page) {
  if (await page.locator('#settings-screen').isVisible()) return;
  // A viewport change can update media-query styles before the panel moves to its new parent.
  await page.waitForFunction(() => document.getElementById('pane-panel')?.parentElement?.id ===
    (matchMedia('(max-width: 1023px)').matches ? 'pane-drawer' : 'pane-rail'));
  const available = page.locator('#pane-menu:visible, #open-settings:visible');
  await available.first().waitFor();
  if (!await page.locator('#open-settings').isVisible()) await page.locator('#pane-menu').click();
  await page.locator('#open-settings').click();
  await page.locator('#settings-screen').waitFor();
}

export async function closeSettings(page: Page) {
  await page.locator('#close-settings').click();
  await page.locator('#settings-screen').waitFor({ state: 'hidden' });
  const drawer = page.locator('#pane-drawer');
  if (await drawer.isVisible()) {
    await page.locator('#close-drawer').click();
    await drawer.waitFor({ state: 'hidden' });
  }
}

export async function checkSidebar(browser: Browser, origin: string) {
  const evidence = process.env.BEARDR_SIDEBAR_SCREENSHOTS ?? fileURLToPath(new URL('../../spike/output/sidebar/', import.meta.url));
  await mkdir(evidence, { recursive: true });
  const mobile = await browser.newPage({ viewport: { width: 412, height: 915 }, deviceScaleFactor: 2.6, isMobile: true, hasTouch: true });
  try {
    await mobile.goto(origin);
    await mobile.locator('#connection-indicator[data-ready="true"]').waitFor();
    const menu = mobile.locator('#pane-menu');
    const heading = mobile.locator('#pane-toggle');
    const drawer = mobile.locator('#pane-drawer');
    assert.equal(await menu.getAttribute('aria-controls'), 'pane-panel');
    assert.ok((await menu.boundingBox())!.x < (await heading.boundingBox())!.x);
    await mobile.screenshot({ path: join(evidence, 'mobile-closed.png') });
    await menu.tap();
    const box = (await drawer.boundingBox())!;
    assert.equal(box.x, 0);
    assert.equal(box.y, 0);
    assert.equal(box.height, 915);
    assert.ok(box.width < 412);
    assert.equal(await menu.getAttribute('aria-expanded'), 'true');
    assert.equal(await heading.getAttribute('aria-expanded'), 'true');
    assert.equal(await drawer.evaluate(el => el.contains(document.activeElement)), true);
    const namedDrawer = mobile.getByRole('dialog', { name: 'pane 목록', exact: true });
    assert.ok(await namedDrawer.getByRole('navigation', { name: 'pane 목록', exact: true }).isVisible());
    const title = await namedDrawer.getByRole('heading', { name: 'pane 목록', exact: true }).boundingBox();
    assert.ok(title && title.width <= 1 && title.height <= 1);
    assert.equal(await drawer.locator('.panel-foot > button').count(), 1);
    await mobile.screenshot({ path: join(evidence, 'mobile-open.png') });
    await mobile.touchscreen.tap(404, 100);
    await drawer.waitFor({ state: 'hidden' });
    assert.equal(await menu.evaluate(el => el === document.activeElement), true);
    await heading.tap();
    await mobile.goBack();
    await drawer.waitFor({ state: 'hidden' });
    assert.equal(await menu.getAttribute('aria-expanded'), 'false');

    await openSettings(mobile);
    assert.equal(await mobile.locator('#close-settings').evaluate(el => el === document.activeElement), true);
    assert.equal(await drawer.isVisible(), false);
    const profile = mobile.getByRole('combobox', { name: '프로필' });
    assert.equal(await profile.inputValue(), 'pi');
    await mobile.screenshot({ path: join(evidence, 'mobile-settings.png') });
    await profile.selectOption('codex');
    const shortcutEdit = mobile.locator('#settings-edit-keybar');
    await shortcutEdit.click();
    await mobile.getByRole('dialog', { name: 'Codex 키 바 편집' }).waitFor();
    await mobile.keyboard.press('Escape');
    await mobile.locator('#key-editor').waitFor({ state: 'hidden' });
    assert.equal(await shortcutEdit.evaluate(el => el === document.activeElement), true);
    await mobile.keyboard.press('Escape');
    await drawer.waitFor();
    assert.equal(await mobile.locator('#open-settings').evaluate(el => el === document.activeElement), true);
    await mobile.goBack();
    await drawer.waitFor({ state: 'hidden' });
  } finally { await mobile.close(); }

  const desktop = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  try {
    await desktop.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { start, showStartupError } from '/src/main.ts';
      const transport = new FakeTransport();
      const panes = await transport.listPanes();
      for (const pane of panes.filter(pane => pane.host.id === 'local')) {
        if (pane.paneId === 'p3') {
          pane.workspace = { ...pane.workspace, id: 'linked', label: 'linked',
            worktree: { repoKey: 'repo', isLinkedWorktree: true } };
          pane.label = '  🟪 Claude Code';
          pane.color = 'purple';
        } else if (pane.paneId === 'p4') {
          pane.workspace = { ...pane.workspace, id: 'other', label: 'other' };
          pane.label = 'Codex 🟩';
          pane.color = 'green';
        } else pane.workspace = { ...pane.workspace, worktree: { repoKey: 'repo', isLinkedWorktree: false } };
      }
      transport.listPanes = async () => panes;
      for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(transport, { demo: true }).catch(showStartupError);` }));
    await desktop.goto(origin);
    await desktop.locator('#connection-indicator[data-ready="true"]').waitFor();
    const panel = desktop.locator('#pane-panel');
    assert.equal(await panel.isVisible(), true);
    assert.equal(await desktop.locator('#pane-menu').isVisible(), false);
    // Linked worktrees remain inside the parent surface; unrelated workspaces start a new one.
    const spaces = panel.locator('.host').first().locator(':scope > ul > .space');
    assert.equal(await spaces.count(), 2);
    const parent = spaces.first();
    const linked = parent.locator(':scope > .worktrees > .worktree');
    assert.equal(await linked.locator('.ws-label').textContent(), 'linked');
    assert.equal(await linked.evaluate(el => getComputedStyle(el).backgroundColor), 'rgba(0, 0, 0, 0)');
    assert.notEqual(await parent.evaluate(el => getComputedStyle(el).backgroundColor), 'rgba(0, 0, 0, 0)');
    const firstBox = (await parent.boundingBox())!;
    const nextBox = (await spaces.last().boundingBox())!;
    assert.equal(nextBox.y - firstBox.y - firstBox.height, 6);
    const choice = linked.getByRole('button', { name: '🟪 Claude Code', exact: true });
    const other = spaces.last().getByRole('button', { name: 'Codex 🟩', exact: true });
    assert.equal(await choice.evaluate(el => getComputedStyle(el, '::before').content), 'none');
    assert.equal(await other.evaluate(el => getComputedStyle(el, '::before').content), '""');
    const box = (await choice.boundingBox())!;
    const line = (await choice.locator('.choice-line').boundingBox())!;
    assert.ok(box.height >= 44);
    assert.equal(line.y - box.y, 6);
    await parent.getByRole('button', { name: '셸', exact: true }).focus();
    await desktop.keyboard.press('Tab');
    assert.equal(await choice.evaluate(el => el === document.activeElement && el.matches(':focus-visible')), true);
    await desktop.screenshot({ path: join(evidence, 'desktop-rail.png') });
    await openSettings(desktop);
    assert.equal(await panel.isVisible(), true);
    await desktop.screenshot({ path: join(evidence, 'desktop-settings.png') });
    await desktop.goBack();
    await desktop.locator('#settings-screen').waitFor({ state: 'hidden' });
    assert.equal(await desktop.locator('#open-settings').evaluate(el => el === document.activeElement), true);
  } finally { await desktop.close(); }
  console.log('Sidebar: mobile modal, desktop rail, history, backdrop, Escape and shared profile editor');
}
