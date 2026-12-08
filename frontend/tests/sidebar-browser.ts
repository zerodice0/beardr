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

export async function checkTerminalRows(browser: Browser, origin: string) {
  const evidence = fileURLToPath(new URL('../../spike/output/shell-rows/', import.meta.url));
  await mkdir(evidence, { recursive: true });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
  const localTitle = `~/projects/${'nested/'.repeat(12)}demo - fish`;
  try {
    await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { displayText } from '/src/pane-display.ts';
      import { start, showStartupError } from '/src/main.ts';
      const transport = new FakeTransport();
      const panes = await transport.listPanes();
      const agent = panes.find(pane => pane.host.id === 'local' && pane.paneId === 'p1');
      const shell = panes.find(pane => pane.host.id === 'local' && pane.paneId === 'p2');
      const remote = panes.find(pane => pane.host.id === 'review');
      const fullLabel = ${JSON.stringify(localTitle)};
      Object.assign(agent, { label: '🟩 [메인] demo-agent', agentStatus: 'idle', summary: undefined, color: 'green' });
      Object.assign(shell, { label: displayText(fullLabel, 80), fullLabel });
      const remoteShell = { ...shell, fullLabel: undefined, label: '~/projects/old - zsh', cwdName: 'remote-demo',
        host: remote.host, workspace: remote.workspace, tab: remote.tab };
      transport.listPanes = async () => [agent, shell, remote, remoteShell];
      const hosts = await transport.listHosts();
      transport.listHosts = async () => hosts.filter(host => host.id === 'local' || host.id === 'review');
      for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(transport, { demo: true }).catch(showStartupError);` }));
    await page.goto(origin);
    const menu = page.locator('#pane-menu');
    const ready = page.locator('#connection-indicator[data-ready="true"]');
    const drawer = page.locator('#pane-drawer');
    await ready.waitFor();
    await menu.tap();
    const agent = drawer.getByRole('button', { name: '🟩 [메인] demo-agent', exact: true });
    const shell = drawer.getByRole('button', { name: 'fish · demo 터미널', exact: true });
    const remote = drawer.getByRole('button', { name: 'zsh · remote-demo 터미널', exact: true });
    const agentMark = agent.locator('.state-glyph[data-state="idle"]');
    const promptMark = shell.locator('.state-glyph[data-state="terminal"]');
    assert.equal(await agent.getAttribute('title'), '대기');
    assert.equal(await shell.getAttribute('title'), localTitle);
    assert.equal(await remote.getAttribute('title'), '~/projects/old - zsh');
    assert.equal(await promptMark.getAttribute('aria-hidden'), 'true');
    assert.ok(await promptMark.locator('svg path').isVisible());
    const dot = (await agentMark.boundingBox())!;
    const prompt = (await promptMark.boundingBox())!;
    assert.deepEqual([prompt.x, prompt.width, prompt.height], [dot.x, 10, 10]);
    assert.equal((await shell.locator('.choice-name').boundingBox())!.x, (await agent.locator('.choice-name').boundingBox())!.x);

    const contrast = () => shell.evaluate(row => {
      const channels = (value: string) => value.match(/[\d.]+/g)!.map(Number);
      const composite = (fg: number[], bg: number[]) => {
        const alpha = fg[3] ?? 1;
        return bg.map((channel, i) => fg[i] * alpha + channel * (1 - alpha));
      };
      const luminance = (rgb: number[]) => rgb.map(value => value / 255)
        .map(value => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
        .reduce((total, value, i) => total + value * [0.2126, 0.7152, 0.0722][i], 0);
      const surface = (el: Element | null): number[] => el
        ? composite(channels(getComputedStyle(el).backgroundColor), surface(el.parentElement))
        : [255, 255, 255];
      const bg = luminance(surface(row));
      return ['.state-glyph path', '.choice-name'].map((selector, i) => {
        const style = getComputedStyle(row.querySelector(selector)!);
        return (luminance(channels(i ? style.color : style.stroke)) + 0.05) / (bg + 0.05);
      });
    });
    const unselected = await contrast();
    assert.ok(unselected[0] >= 3 && unselected[1] >= 4.5, `Unselected prompt and text contrast: ${unselected}`);
    await page.screenshot({ path: join(evidence, 'drawer-390x844.png') });
    await shell.tap();
    await drawer.waitFor({ state: 'hidden' });
    await ready.waitFor();
    assert.equal(await page.locator('#pane-status').textContent(), `${localTitle.slice(0, 79)}…`);
    await menu.tap();
    assert.equal(await shell.getAttribute('aria-current'), 'true');
    const selected = await contrast();
    assert.ok(selected[0] >= 3 && selected[1] >= 4.5, `Selected prompt and text contrast: ${selected}`);
    console.log(`Drawer terminal rows: unselected prompt/text ${unselected.map(n => n.toFixed(2)).join('/')}, selected ${selected.map(n => n.toFixed(2)).join('/')}`);
  } finally { await page.close(); }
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
    // The linked workspace and the unrelated workspace each merge with their only pane.
    const spaces = panel.locator('.host').first().locator(':scope > ul > .space');
    assert.equal(await spaces.count(), 2);
    const parent = spaces.first();
    const linked = parent.locator(':scope > .worktrees > .worktree');
    const choice = linked.getByRole('button', { name: 'linked', exact: true });
    const other = spaces.last().getByRole('button', { name: 'other', exact: true });
    assert.equal(await choice.locator('.choice-summary').textContent(), '🟪 Claude Code · 시험 47개 통과');
    assert.equal(await choice.locator('.choice-summary svg').count(), 1);
    assert.equal(await choice.evaluate(el => getComputedStyle(el, '::before').content), '""');
    assert.equal(await other.evaluate(el => getComputedStyle(el, '::before').content), 'none');
    for (const row of [choice, other]) {
      assert.equal(await row.getAttribute('data-color'), null);
      assert.equal(await row.evaluate(el => getComputedStyle(el, '::after').content), 'none');
      assert.equal(await row.locator('.state-glyph').isVisible(), true);
    }
    const box = (await choice.boundingBox())!;
    const glyph = (await choice.locator('.state-glyph').boundingBox())!;
    assert.ok(box.height >= 42);
    assert.ok(Math.abs(box.y + box.height / 2 - glyph.y - glyph.height / 2) < 1);
    await parent.getByRole('button', { name: '셸 터미널', exact: true }).focus();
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
