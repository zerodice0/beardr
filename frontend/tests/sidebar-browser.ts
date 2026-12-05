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
    const title = (await mobile.locator('#panes-title').boundingBox())!;
    const workspace = (await mobile.locator('.space-row').first().boundingBox())!;
    assert.ok(title.y + title.height <= workspace.y);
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
    await desktop.goto(origin);
    await desktop.locator('#connection-indicator[data-ready="true"]').waitFor();
    const panel = desktop.locator('#pane-panel');
    assert.equal(await panel.isVisible(), true);
    assert.equal(await desktop.locator('#pane-menu').isVisible(), false);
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
