import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Locator, Browser, CDPSession, Page } from 'playwright';

async function touchHeading(page: Page, cdp: CDPSession, dx = 0, hold = 0) {
  const { x, y, width, height } = (await page.locator('#pane-toggle').boundingBox())!;
  const p = { x: Math.round(x + width / 2), y: Math.round(y + height / 2) };
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [p] });
  if (hold) await page.waitForTimeout(hold);
  if (dx) await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ ...p, x: p.x + dx }] });
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
}

function bindingsWorkspace(tree: Locator, host: string) {
  return tree.locator('.host').filter({ hasText: host }).getByRole('button', { name: '키 설정', exact: true });
}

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
    const touch = (dx: number, hold = 0) => touchHeading(page, cdp, dx, hold);
    await title('🟧 [메인] orange-beaver');
    assert.deepEqual(await chips.getByRole('button').allTextContents(),
      ['개발 / 🟧 [메인] orange-beaver', '개발 / 셸', 'Claude Code', 'Codex']);
    assert.equal(await chips.locator('[aria-current]').textContent(), '개발 / 🟧 [메인] orange-beaver');
    await page.screenshot({ path: join(evidence, 'mobile-chips.png') });
    await chips.getByRole('button', { name: 'Claude Code' }).tap();
    await title('Claude Code');
    await touch(-75);
    await title('Codex');
    await touch(-75);
    await title('Codex');
    await touch(75);
    await title('Claude Code');
    // A click-only activation with a nonzero detail is not the gesture's browser click.
    const clickOnly = () => heading.evaluate(button =>
      button.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true, cancelable: true })));
    await clickOnly();
    await drawer.waitFor();
    await page.keyboard.press('Escape');
    await touch(0, 650);
    await title('Codex');
    await clickOnly();
    await drawer.waitFor();
    await page.keyboard.press('Escape');
    await heading.press('Enter');
    await drawer.waitFor();
    const previous = recent.getByRole('button', { name: 'Claude Code', exact: true });
    assert.equal(await previous.count(), 1);
    assert.equal(await previous.evaluate(button =>
      document.getElementById(button.getAttribute('aria-describedby')!)?.textContent), 'lab / beardr');
    assert.equal(await recent.getByRole('button').count(), 2);
    await page.screenshot({ path: join(evidence, 'mobile-recent.png') });
    await bindingsWorkspace(drawer.locator('#pane-tree'), 'review').tap();
    await title('pi · 키 변경');
    assert.equal(await chips.isVisible(), false);
    await touch(75);
    await title('pi · 키 변경');
    await touch(0, 650);
    await title('Codex');
    await heading.tap();
    await drawer.waitFor();
    // This shortcut points to a remote whose pane and terminal IDs match the initial local pane.
    await recent.getByRole('button', { name: 'pi · 키 변경', exact: true }).tap();
    await title('pi · 키 변경');
    assert.match((await page.locator('#pane-path').textContent())!, /review/);
  } finally {
    await cdp.detach();
    await page.close();
  }
  await checkUnavailableShortcuts(browser, origin);
  console.log('Pane shortcuts: duplicate labels, host lookup failure and recovery, stale/disabled targets, recent fallback and independent activations');
}

declare global {
  interface Window {
    shortcutFixture: { hosts: 'error' | 'limited' | 'ready'; removePane: boolean; attached: string[] };
  }
}

async function checkUnavailableShortcuts(browser: Browser, origin: string) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const cdp = await page.context().newCDPSession(page);
  try {
    await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
      import { FakeTransport } from '/src/fake-transport.ts';
      import { start, showStartupError } from '/src/main.ts';
      const fixture = window.shortcutFixture = { hosts: 'error', removePane: false, attached: [] };
      class ShortcutTransport extends FakeTransport {
        async listPanes() {
          const panes = await super.listPanes();
          // A cached remote comes first, even when the separate machine lookup fails.
          return [panes[4], ...panes.filter((pane, index) => index !== 4 && !(fixture.removePane && pane.paneId === 'p4'))]
            .map(pane => ['p3', 'p4'].includes(pane.paneId) ? { ...pane, label: '같은 이름' } : pane);
        }
        async listHosts() {
          if (fixture.hosts === 'error') throw new Error('machine lookup failed');
          const hosts = (await super.listHosts()).filter(host => host.id !== 'quiet');
          if (fixture.hosts === 'ready') return hosts;
          return hosts.map(host => host.id === 'review' ? { ...host, stale: true }
            : { ...host, status: host.id === 'local' ? 'local_unavailable' : 'unavailable' });
        }
        attach(...args) {
          fixture.attached.push(args.slice(0, 2).join('/'));
          return super.attach(...args);
        }
      }
      for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
      document.getElementById('access-screen').hidden = true;
      start(new ShortcutTransport(), { demo: true }).catch(showStartupError);` }));
    await page.goto(origin);
    const ready = page.locator('#connection-indicator[data-ready="true"]');
    const heading = page.locator('#pane-toggle');
    const drawer = page.locator('#pane-drawer');
    const tree = drawer.locator('#pane-tree');
    const notice = drawer.locator('#pane-host-notice');
    const choice = (name: string) => tree.getByRole('button', { name, exact: true });
    const local = choice('셸 터미널');
    const remote = bindingsWorkspace(tree, 'review');
    const unreachable = bindingsWorkspace(tree, 'wsl');
    const chips = page.locator('#pane-chips');
    const recent = drawer.locator('#recent-panes');
    const attachLog = () => page.evaluate(() => window.shortcutFixture.attached);
    const refresh = (hosts: Window['shortcutFixture']['hosts'], removePane = false) => page.evaluate(next => {
      Object.assign(window.shortcutFixture, next);
      document.dispatchEvent(new Event('visibilitychange'));
    }, { hosts, removePane });
    const enabled = page.locator('button:enabled');
    const disabled = page.locator('button:disabled');
    const reason = async (button: ReturnType<typeof choice>) => button.evaluate(el =>
      el.getAttribute('aria-describedby')!.split(' ').map(id => document.getElementById(id)?.textContent).join(' / '));

    await ready.waitFor();
    assert.deepEqual(await attachLog(), ['local/vt-p1']);
    await heading.tap();
    await notice.waitFor();
    assert.match(await notice.textContent() ?? '', /머신 목록을 확인하지 못해/);
    assert.equal(await remote.count(), 0);
    assert.equal(await local.isEnabled(), true);

    await refresh('ready');
    await remote.and(enabled).waitFor();
    assert.equal(await notice.isVisible(), false);
    assert.equal(await bindingsWorkspace(tree, 'quiet').count(), 0);
    await refresh('limited');
    await Promise.all([local, remote, unreachable].map(button => button.and(disabled).waitFor()));
    assert.match(await reason(local), /로컬 herdr에 연결할 수 없음/);
    assert.match(await reason(remote), /이전 목록/);
    assert.match(await reason(unreachable), /연결 불가/);
    await remote.evaluate(button => (button as HTMLButtonElement).click());
    assert.deepEqual(await attachLog(), ['local/vt-p1']);

    await refresh('error');
    await notice.waitFor();
    assert.equal(await remote.count(), 0);
    await local.and(enabled).waitFor();
    await refresh('ready');
    await remote.and(enabled).waitFor();
    await page.keyboard.press('Escape');

    for (const [i, id] of ['vt-p3', 'vt-p4'].entries()) {
      const chip = chips.getByRole('button', { name: `${i + 1}. 같은 이름`, exact: true });
      await chip.tap();
      assert.equal(await chip.getAttribute('aria-current'), 'true');
      assert.equal((await attachLog()).at(-1), `local/${id}`);
    }
    await heading.tap();
    await remote.tap();
    await ready.waitFor();
    assert.equal((await attachLog()).at(-1), 'review/vt-p1');

    await heading.tap();
    assert.equal(await recent.getByRole('button', { name: '같은 이름', exact: true }).count(), 2);
    await refresh('ready', true);
    await page.waitForFunction(() => document.querySelectorAll('#recent-panes button[aria-label="같은 이름"]').length === 1);
    assert.match(await recent.getByRole('button').first().getAttribute('data-pane-key') ?? '', /vt-p3/);
    await page.keyboard.press('Escape');
    await touchHeading(page, cdp, 0, 650);
    await chips.getByRole('button', { name: '같은 이름', exact: true }).and(page.locator('[aria-current]')).waitFor();
    assert.equal((await attachLog()).at(-1), 'local/vt-p3');
    assert.equal(await drawer.isVisible(), false);
  } finally {
    await cdp.detach();
    await page.close();
  }
}
