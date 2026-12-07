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
  const awaitDirection = (from: number, value: string) => page.waitForFunction(({ from, value }) =>
    window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []).slice(from).includes(value),
  { from, value }, { timeout: 3000 });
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
  assert.equal(await key('줄바꿈').getAttribute('aria-disabled'), 'true');
  await page.evaluate(() => window.finishDemoBindings());
  await page.locator('#keybar button[aria-label="줄바꿈"][aria-disabled="false"]').waitFor({ state: 'attached' });
  await expanded(true);
  await noKeyboard();
  assert.deepEqual(await logical(), []);
  assert.deepEqual(await overlay.getByRole('button').evaluateAll(buttons => buttons.map(button => button.getAttribute('aria-label'))),
    ['Esc', '위', 'Backspace', '왼쪽', 'Enter', '오른쪽', 'Tab', '아래']);
  const panelBox = await overlay.boundingBox();
  assert.ok(panelBox);
  assert.deepEqual([panelBox.width, panelBox.height], [140, 140]);
  assert.ok(await overlay.getByRole('button').evaluateAll(buttons => buttons.every(button => {
    const box = button.getBoundingClientRect();
    return box.width === 44 && box.height === 44;
  })));
  assert.equal(await overlay.evaluate(el => {
    const { right, bottom } = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(right - 20, bottom - 20));
  }), false, 'The empty corner must let taps reach the terminal');
  const border = () => pad.evaluate(button => getComputedStyle(button, '::before').borderTopColor);
  const openBorder = await border();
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
    await pad.tap();
    const hold = async (name: string, expected: string, repeat: boolean) => {
      const target = await overlay.getByRole('button', { name, exact: true }).boundingBox();
      assert.ok(target);
      const before = (await logical()).length;
      await touch('touchStart', target.x + target.width / 2, target.y + target.height / 2);
      try {
        if (repeat) await page.waitForFunction(count => window.demoInputs.flatMap(input =>
          input.kind === 'logical' ? input.keys : []).length >= count + 2, before, { timeout: 3000 });
        else {
          await page.waitForTimeout(525);
          assert.equal((await logical()).length, before);
        }
      } finally { await touch('touchEnd'); }
      const sent = (await logical()).slice(before);
      assert.ok(repeat ? sent.length >= 2 : sent.length === 1);
      assert.ok(sent.every(value => value === expected));
    };
    await hold('위', 'up', true);
    await hold('Esc', 'esc', false);
    await hold('Tab', 'tab', false);
    await hold('Backspace', 'backspace', true);
    await hold('Enter', 'enter', false);
    await pad.tap();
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
      assert.equal(await border(), openBorder, 'Dragging uses the same mint border as the open trigger');
      await page.screenshot({ path: `${evidence}drag-390x844.png` });
      await page.waitForFunction(before => window.demoInputs.flatMap(input => input.kind === 'logical' ? input.keys : []).length >= before + 2,
        beforeDrag, { timeout: 3000 });
      assert.ok((await logical()).slice(beforeDrag).every(direction => direction === 'right'));
      const beforeTurn = (await logical()).length;
      await touch('touchMove', x, y - 45);
      await awaitDirection(beforeTurn, 'up');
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
      const beforeDrag = (await logical()).length;
      await touch('touchMove', x, y - 45);
      await awaitDirection(beforeDrag, 'up');
    } finally { await touch('touchEnd'); }
    await expanded(true);
    const collapse = page.getByRole('button', { name: '키 바 접기', exact: true });
    const target = await collapse.boundingBox();
    assert.ok(target);
    const trace = await collapse.evaluateHandle(button => {
      const controller = new AbortController();
      const events: { type: string; time: number }[] = [];
      for (const type of ['pointerdown', 'touchstart', 'pointerup', 'touchend', 'pointercancel', 'click']) {
        button.addEventListener(type, event => events.push({ type, time: Math.round(event.timeStamp) }),
          { signal: controller.signal });
      }
      return { controller, events };
    });
    try {
      const tapCollapse = async () => {
        await touch('touchStart', target.x + target.width / 2, target.y + target.height / 2);
        await touch('touchEnd');
      };
      // This is the first native tap following the swipe. No mouse events are injected.
      await tapCollapse();
      await page.waitForTimeout(375);
      if (await overlay.isVisible()) {
        await tapCollapse();
        await page.waitForTimeout(375);
      }
      const events = await trace.evaluate(state => state.events);
      console.log('Directional pad: CDP swipe then collapse:', JSON.stringify(events));
      assert.ok(events.some(event => event.type === 'pointerdown') && events.some(event => event.type === 'pointerup'));
      if (await overlay.isVisible()) {
        // Fall back only if the input backend delivered touch events without a click.
        assert.ok(events.some(event => event.type === 'touchstart') && events.some(event => event.type === 'touchend'));
        assert.ok(!events.some(event => event.type === 'click'), 'A delivered touch click must collapse the key bar');
        await collapse.click();
      }
      await overlay.waitFor({ state: 'hidden', timeout: 3000 });
    } finally {
      await trace.evaluate(state => state.controller.abort());
      await trace.dispose();
    }
    await page.getByRole('button', { name: '키 바 펼치기', exact: true }).click();
    await pad.waitFor();
    await expanded(false);
  } finally { await cdp.detach(); }

  await openSettings(page);
  await page.getByRole('button', { name: '키 바 편집', exact: true }).click();
  const dialog = page.getByRole('dialog');
  const special = dialog.getByRole('combobox', { name: '특수키' });
  const add = dialog.getByRole('button', { name: '키 추가', exact: true });
  const remove = dialog.getByRole('button', { name: '✥ 삭제', exact: true });
  assert.equal(await special.locator('optgroup[label="이동"] option[value="dpad"]').textContent(), '십자키');
  const settings = dialog.getByRole('group', { name: '십자키', exact: true });
  const corner = settings.getByRole('combobox', { name: '오른쪽 아래', exact: true });
  assert.deepEqual(await settings.getByRole('combobox').evaluateAll(selects =>
    selects.map(select => (select as HTMLSelectElement).value)), ['esc', 'backspace', 'tab', '']);
  await page.screenshot({ path: `${evidence}editor-390x844.png` });
  const choices = (selector: typeof special) => selector.locator('optgroup option').evaluateAll(options =>
    options.map(option => (option as HTMLOptionElement).value));
  const cornerChoices = await choices(corner);
  assert.deepEqual(cornerChoices, (await choices(special)).filter(id => id !== 'dpad'));
  assert.ok(cornerChoices.includes('clear'));
  await corner.selectOption('clear');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await closeSettings(page);
  await pad.tap();
  const clear = overlay.getByRole('button', { name: 'Clear (전송 불가)', exact: true });
  assert.equal(await clear.getAttribute('aria-disabled'), 'true');
  const beforeClear = await page.evaluate(() => window.demoInputs.length);
  await clear.tap({ force: true });
  assert.equal(await page.evaluate(() => window.demoInputs.length), beforeClear);
  await pad.tap();
  await openSettings(page);
  await page.getByRole('button', { name: '키 바 편집', exact: true }).click();
  assert.equal(await corner.inputValue(), 'clear');
  await corner.selectOption('f2');
  await special.selectOption('dpad');
  assert.equal(await dialog.locator('#chord-preview > span').textContent(), '✥');
  await add.click();
  assert.match(await dialog.getByRole('alert').textContent() ?? '', /하나만/);
  assert.equal(await remove.count(), 1);
  await remove.click();
  assert.equal(await remove.count(), 0);
  await add.click();
  assert.equal(await remove.count(), 1);
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await closeSettings(page);
  await pad.waitFor();
  assert.equal(await pad.count(), 1);
  await page.reload();
  await pad.waitFor();
  await key('Ctrl').tap();
  await pad.tap();
  await overlay.getByRole('button', { name: 'F2', exact: true }).tap();
  assert.equal((await logical()).at(-1), 'ctrl+f2');
  await pad.tap();
  await openSettings(page);
  await page.getByRole('button', { name: '키 바 편집', exact: true }).click();
  await dialog.getByRole('button', { name: '기본값으로 되돌리기', exact: true }).click();
  assert.equal(await corner.inputValue(), '');
  console.log('Directional pad: mobile toggle, taps, repeat, drag, modifier latch, profile settings and captures');
}
