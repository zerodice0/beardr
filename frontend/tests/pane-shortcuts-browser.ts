import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Browser } from 'playwright';

export async function checkPaneShortcuts(browser: Browser, origin: string) {
  const evidence = fileURLToPath(new URL('../../spike/output/pane-shortcuts/', import.meta.url));
  await mkdir(evidence, { recursive: true });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    await page.goto(origin);
    const ready = page.locator('#connection-indicator[data-ready="true"]');
    const heading = page.locator('#pane-toggle');
    const drawer = page.locator('#pane-drawer');
    const chips = page.locator('#pane-chips');
    const recent = drawer.locator('#recent-panes');
    const title = async (label: string) => {
      await page.getByText(label, { exact: true }).and(page.locator('#pane-title')).waitFor();
      await ready.waitFor();
      assert.equal(await drawer.isVisible(), false);
    };
    const touch = async (dx: number, hold = 0) => {
      const { x, y, width, height } = (await heading.boundingBox())!;
      const p = { x: Math.round(x + width / 2), y: Math.round(y + height / 2) };
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [p] });
      if (hold) await page.waitForTimeout(hold);
      if (dx) await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ ...p, x: p.x + dx }] });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    };
    await title('🟧 [메인] orange-beaver');
    assert.deepEqual(await chips.getByRole('button').allTextContents(),
      ['개발 / 🟧 [메인] orange-beaver', '개발 / 셸', '2 / Claude Code', '2 / Codex']);
    assert.equal(await chips.locator('[aria-current]').textContent(), '개발 / 🟧 [메인] orange-beaver');
    await page.screenshot({ path: join(evidence, 'mobile-chips.png') });
    await chips.getByRole('button', { name: '2 / Claude Code' }).tap();
    await title('Claude Code');
    await touch(-75);
    await title('Codex');
    await touch(-75);
    await title('Codex');
    await touch(75);
    await title('Claude Code');
    await touch(0, 650);
    await title('Codex');
    await heading.tap();
    await drawer.waitFor();
    assert.deepEqual(await recent.getByRole('button').allTextContents(), ['Claude Codelab / beardr', '🟧 [메인] orange-beaverlab / beardr']);
    await page.screenshot({ path: join(evidence, 'mobile-recent.png') });
    await drawer.getByRole('button', { name: 'pi · 키 변경', exact: true }).tap();
    await title('pi · 키 변경');
    assert.equal(await chips.isVisible(), false);
    await touch(75);
    await title('pi · 키 변경');
    await touch(0, 650);
    await title('Codex');
    await heading.tap();
    await drawer.waitFor();
    // This shortcut points to a remote whose pane and terminal IDs match the initial local pane.
    await recent.getByRole('button', { name: /pi · 키 변경.*review/ }).tap();
    await title('pi · 키 변경');
    assert.match((await page.locator('#pane-path').textContent())!, /review/);
  } finally {
    await cdp.detach();
    await page.close();
  }
  console.log('Pane shortcuts: chips, touch swipes and edge behavior, long press, drawer tap, cross-host recent selection');
}
