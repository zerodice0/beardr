import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { Page } from 'playwright';
import { closeSettings, openSettings } from './sidebar-browser.ts';

const evidence = fileURLToPath(new URL('../../spike/output/dpad-web/', import.meta.url));
export async function checkDpad(page: Page) {
  const key = (name: string) => page.locator('#keybar').getByRole('button', { name, exact: true });
  const pad = key('방향키');
  const overlay = page.locator('#direction-pad');
  const logical = () => page.evaluate(() => window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []));
  const noKeyboard = async () => assert.equal(await page.locator('#terminal textarea').evaluate(el => document.activeElement === el), false);
  const expanded = async (expected: boolean) => {
    assert.equal(await pad.getAttribute('aria-expanded'), String(expected));
    assert.equal(await overlay.isVisible(), expected);
  };
  await mkdir(evidence, { recursive: true });
  await pad.scrollIntoViewIfNeeded();
  await expanded(false);
  await page.screenshot({ path: `${evidence}closed-390x844.png` });
  await pad.tap();
  await expanded(true);
  await noKeyboard();
  assert.deepEqual(await logical(), []);
  assert.ok(await overlay.getByRole('button').evaluateAll(buttons => buttons.length === 4 && buttons.every(button => {
    const box = button.getBoundingClientRect();
    return box.width >= 44 && box.height >= 44;
  })));
  await page.screenshot({ path: `${evidence}open-390x844.png` });
  await overlay.getByRole('button', { name: '오른쪽', exact: true }).tap();
  assert.deepEqual(await logical(), ['right']);
  await expanded(true);
  await noKeyboard();
  // This cell is away from both the cursor and links in the test pane.
  await page.locator('#terminal canvas').first().tap({ position: { x: 120, y: 200 } });
  await expanded(false);
  await pad.tap();
  await pad.tap();
  await expanded(false);

  const cdp = await page.context().newCDPSession(page);
  const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', x?: number, y?: number) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: x === undefined || y === undefined ? [] : [{ x, y }] });
  const box = await pad.boundingBox();
  assert.ok(box);
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  const readScroll = () => page.locator('#keybar').evaluate(el => el.scrollLeft);
  try {
    const scrollBefore = await readScroll();
    const beforeDrag = (await logical()).length;
    await touch('touchStart', x, y);
    try {
      // The trigger is at the right edge of the strip. A rightward finger
      // movement would bring earlier keys into view if native panning won.
      assert.ok(scrollBefore > 0);
      await touch('touchMove', x + 50, y);
      await page.locator('.dpad-hint').filter({ hasText: '→' }).waitFor();
      assert.equal((await logical())[beforeDrag], 'right');
      await expanded(false);
      await page.screenshot({ path: `${evidence}drag-390x844.png` });
      await page.waitForFunction(before => window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []).length >= before + 2,
        beforeDrag, { timeout: 3000 });
      assert.ok((await logical()).slice(beforeDrag).every(direction => direction === 'right'));
      await touch('touchMove', x, y - 45);
      assert.equal((await logical()).at(-1), 'up');
      await touch('touchMove', x, y);
      await page.locator('.dpad-hint').waitFor({ state: 'hidden' });
      const stopped = await logical();
      await page.waitForTimeout(160);
      assert.deepEqual(await logical(), stopped);
    } finally { await touch('touchEnd'); }
    assert.equal(await readScroll(), scrollBefore, 'Dragging the pad must not scroll the key bar');
    await expanded(false);
    await noKeyboard();

    await pad.tap();
    await touch('touchStart', x, y);
    try {
      await touch('touchMove', x, y - 45);
      assert.equal((await logical()).at(-1), 'up');
    } finally { await touch('touchEnd'); }
    await expanded(true);
    await page.locator('#toggle-keybar').tap();
    assert.equal(await overlay.isHidden(), true);
    await page.locator('#toggle-keybar').tap();
    await expanded(false);
  } finally { await cdp.detach(); }

  await openSettings(page);
  await page.getByRole('button', { name: '키 바 편집', exact: true }).tap();
  const dialog = page.getByRole('dialog');
  const special = dialog.getByRole('combobox', { name: '특수키' });
  const add = dialog.getByRole('button', { name: '키 추가', exact: true });
  const remove = dialog.getByRole('button', { name: '✥ 삭제', exact: true });
  assert.equal(await special.locator('optgroup[label="이동"] option[value="dpad"]').textContent(), '십자키');
  await special.selectOption('dpad');
  await special.scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${evidence}editor-390x844.png` });
  assert.equal(await dialog.locator('#chord-preview > span').textContent(), '✥');
  await add.tap();
  assert.match(await dialog.getByRole('alert').textContent() ?? '', /하나만/);
  assert.equal(await remove.count(), 1);
  await remove.tap();
  assert.equal(await remove.count(), 0);
  await add.tap();
  assert.equal(await remove.count(), 1);
  await dialog.getByRole('button', { name: '닫기', exact: true }).tap();
  await closeSettings(page);
  await pad.waitFor();
  assert.equal(await pad.count(), 1);
  console.log('Directional pad: mobile toggle, taps, drag, indicator, key strip, editor and captures');
}
