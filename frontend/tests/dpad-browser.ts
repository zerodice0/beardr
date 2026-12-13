import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { Page } from 'playwright';
import { closeSettings, openSettings } from './sidebar-browser.ts';

const evidence = fileURLToPath(new URL('../../spike/output/dpad-web/', import.meta.url));
export async function checkDpad(page: Page) {
  const key = (name: string) => page.locator('#keybar').getByRole('button', { name, exact: true });
  const pad = page.locator('#dpad-action').getByRole('button', { name: '방향키', exact: true });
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
  assert.equal(await key('방향키').count(), 0);
  const padBox = await pad.boundingBox();
  const attachment = page.locator('#attach-image');
  const attachmentBox = await attachment.boundingBox();
  assert.ok(padBox && attachmentBox && Math.abs(padBox.x + padBox.width - attachmentBox.x) < 1);
  assert.equal(await attachment.isEnabled(), true);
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
    ['Esc', '위', 'Backspace', '왼쪽', 'Enter', '오른쪽', 'Tab', '아래', '마우스 모드 켜기']);
  const panelBox = await overlay.boundingBox();
  assert.ok(panelBox);
  assert.deepEqual([panelBox.width, panelBox.height], [140, 140]);
  assert.ok(Math.abs(panelBox.x + panelBox.width / 2 - padBox.x - padBox.width / 2) < 1);
  assert.ok(panelBox.y + panelBox.height < padBox.y);
  assert.ok(await overlay.getByRole('button').evaluateAll(buttons => buttons.every(button => {
    const box = button.getBoundingClientRect();
    return box.width === 44 && box.height === 44;
  })));
  const mouse = overlay.getByRole('button', { name: '마우스 모드 켜기', exact: true });
  assert.equal(await mouse.locator('svg[aria-hidden="true"]').count(), 1);
  assert.equal(await overlay.evaluate(el => {
    const { right, bottom } = el.getBoundingClientRect();
    return document.elementFromPoint(right - 20, bottom - 20)?.closest('button')?.dataset.cell;
  }), 'mouse', 'The bottom-right corner is the fixed mouse cell');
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
    assert.ok(await page.locator('#keybar').evaluate(el => el.scrollWidth > el.clientWidth));
    await page.getByRole('button', { name: '다음 키 보기' }).tap();
    const scrollBefore = await readScroll();
    assert.ok(scrollBefore > 0);
    const beforeDrag = (await logical()).length;
    await touch('touchStart', x, y);
    try {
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

    const toggle = page.locator('#toggle-keybar');
    const target = await toggle.boundingBox();
    assert.ok(target);
    const trace = await toggle.evaluateHandle(button => {
      const controller = new AbortController();
      const events: { type: string; time: number }[] = [];
      for (const type of ['pointerdown', 'touchstart', 'pointerup', 'touchend', 'pointercancel', 'click']) {
        button.addEventListener(type, event => events.push({ type, time: Math.round(event.timeStamp) }),
          { signal: controller.signal });
      }
      return { controller, events };
    });
    try {
      await pad.tap();
      await expanded(true);
      const beforeDrag = (await logical()).length;
      await touch('touchStart', x, y);
      try {
        await touch('touchMove', x, y - 45);
        await awaitDirection(beforeDrag, 'up');
      } finally { await touch('touchEnd'); }
      // A single native tap immediately follows the swipe, with no mouse fallback.
      await touch('touchStart', target.x + target.width / 2, target.y + target.height / 2);
      await touch('touchEnd');
      const events = await trace.evaluate(state => state.events);
      console.log('Directional pad: CDP swipe then first collapse tap:', JSON.stringify(events));
      assert.deepEqual(events.filter(event => event.type.startsWith('pointer')).map(event => event.type), ['pointerdown', 'pointerup']);
      assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
      await overlay.waitFor({ state: 'hidden', timeout: 3000 });
      await toggle.dispatchEvent('click', { detail: 1 });
      assert.equal(await toggle.getAttribute('aria-expanded'), 'false', 'A compatibility click must not toggle again');
    assert.equal(await pad.isVisible(), false);
    } finally {
      await trace.evaluate(state => state.controller.abort());
      await trace.dispose();
    }
    await toggle.press('Space');
    await pad.waitFor();
    await expanded(false);
    const tx = target.x + target.width / 2, ty = target.y + target.height / 2;
    await touch('touchStart', tx, ty);
    try {
      await touch('touchMove', tx - 14, ty);
      await touch('touchMove', tx, ty);
    } finally { await touch('touchEnd'); }
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true', 'Moving beyond 9px must cancel a tap even after returning');

    await pad.tap();
    const beforeMode = await page.evaluate(() => window.demoInputs.length);
    assert.equal(await mouse.isDisabled(), true);
    const mouseBox = await mouse.boundingBox();
    assert.ok(mouseBox);
    await page.touchscreen.tap(mouseBox.x + mouseBox.width / 2, mouseBox.y + mouseBox.height / 2);
    await mouse.dispatchEvent('click', { detail: 0 });
    assert.equal(await overlay.isVisible(), true, 'The demo mouse cell cannot change modes');
    assert.equal(await page.getByRole('button', { name: '마우스 모드 끄기', exact: true }).count(), 0);
    await pad.tap();
    const terminal = await page.locator('#terminal canvas').first().boundingBox();
    assert.ok(terminal);
    await touch('touchStart', terminal.x + 80, terminal.y + 80);
    await touch('touchMove', terminal.x + 80, terminal.y + 160);
    await touch('touchEnd');
    await page.touchscreen.tap(terminal.x + 80, terminal.y + 80);
    assert.equal(await page.evaluate(() => window.demoInputs.length), beforeMode, 'The demo must not send touch mouse reports');
    await expanded(false);
  } finally { await cdp.detach(); }

  await openSettings(page);
  await page.getByRole('button', { name: '키 바 편집', exact: true }).click();
  const dialog = page.getByRole('dialog');
  const special = dialog.getByRole('combobox', { name: '특수키' });
  const add = dialog.getByRole('button', { name: '키 추가', exact: true });
  const remove = dialog.getByRole('button', { name: '✥ 삭제', exact: true });
  const fixed = dialog.locator('li').filter({ has: page.getByRole('button', { name: '✥ 삭제', exact: true }) });
  assert.match(await fixed.locator('code').textContent() ?? '', /첨부 버튼 왼쪽에 고정/);
  assert.equal(await fixed.locator('[data-action="up"], [data-action="down"]').count(), 0);
  await dialog.getByRole('button', { name: '^C 위로', exact: true }).click();
  assert.deepEqual(await dialog.locator('#editor-items input').evaluateAll(fields =>
    fields.map(field => (field as HTMLInputElement).value)), ['^C', 'Esc', '줄바꿈', 'Ctrl', 'Alt', 'Shift', 'F5', 'F6', 'F7', 'F8', '✥']);
  assert.equal(await special.locator('optgroup[label="이동"] option[value="dpad"]').textContent(), '십자키');
  const settings = dialog.getByRole('group', { name: '십자키', exact: true });
  const corner = settings.getByRole('combobox', { name: '왼쪽 위', exact: true });
  assert.equal(await settings.getByRole('combobox', { name: '오른쪽 아래', exact: true }).count(), 0);
  assert.deepEqual(await settings.getByRole('combobox').evaluateAll(selects =>
    selects.map(select => (select as HTMLSelectElement).value)), ['esc', 'backspace', 'tab']);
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
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await closeSettings(page);
  assert.equal(await pad.count(), 0);
  await openSettings(page);
  await page.getByRole('button', { name: '키 바 편집', exact: true }).click();
  await special.selectOption('dpad');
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
  assert.equal(await corner.inputValue(), 'esc');
  console.log('Directional pad: mobile toggle, taps, repeat, drag, modifier latch, profile settings, disabled demo mouse cell and captures');
}
