import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Browser } from 'playwright';

export async function checkAgentPicker(browser: Browser, origin: string) {
  const evidence = fileURLToPath(new URL('../../spike/output/agent-picker/', import.meta.url));
  await mkdir(evidence, { recursive: true });
  for (const mobile of [false, true]) {
    const page = await browser.newPage({ viewport: mobile ? { width: 390, height: 844 } : { width: 1440, height: 900 },
      isMobile: mobile, hasTouch: mobile });
    try {
      await page.route('**/src/bootstrap.ts', route => route.fulfill({ contentType: 'application/javascript', body: `
        import { FakeTransport } from '/src/fake-transport.ts';
        import { start, showStartupError } from '/src/main.ts';
        class PickerTransport extends FakeTransport {
          async listPanes() {
            const panes = await super.listPanes();
            return [...panes, { ...panes[0], agentName: 'hidden-agent', host: { id: 'denied', label: 'Denied', platform: 'linux' } }];
          }
          async listHosts() {
            return (await super.listHosts()).map(host => ({ ...host, stale: host.id === 'quiet' }));
          }
          attach(host, terminal, ...rest) {
            window.attached = { host, terminal };
            return super.attach(host, terminal, ...rest);
          }
        }
        for (const id of ['workbench', 'pane-toggle']) document.getElementById(id).hidden = false;
        document.getElementById('access-screen').hidden = true;
        start(new PickerTransport(), { demo: true }).catch(showStartupError);` }));
      await page.goto(origin);
      const connection = page.locator('#connection-indicator[data-ready="true"]');
      await connection.waitFor();
      const drawer = page.locator('#pane-drawer');
      if (mobile) await page.locator('#pane-menu').tap();
      const trigger = page.locator('#pane-panel').getByRole('button', { name: '에이전트 선택' });
      await trigger.click();
      const picker = page.getByRole('dialog', { name: '에이전트 선택' });
      await picker.waitFor();
      const rows = picker.locator('.agent-picker-row');
      const names = () => rows.locator('.agent-picker-name').allTextContents();
      const attention = ['Codex', 'Claude Code', '🟧 [메인] orange-beaver', 'pi · WSL', 'pi · 키 변경', 'pi · 빈 목록'];
      assert.deepEqual(await names(), attention);
      assert.equal(await rows.filter({ hasText: 'pi · 빈 목록' }).isDisabled(), true);
      assert.equal(await picker.getByText('hidden-agent').count(), 0);
      assert.equal(await picker.getByText('명령 실행 승인을 기다립니다').isVisible(), true);
      assert.equal(await picker.getByRole('button', { name: '닫기' }).evaluate(el => el === document.activeElement), true);
      await page.keyboard.press('Tab');
      const search = picker.getByRole('searchbox', { name: '이름 검색' });
      assert.equal(await search.evaluate(el => el === document.activeElement), true);
      await page.keyboard.press('Escape');
      await picker.waitFor({ state: 'hidden' });
      assert.equal(await trigger.evaluate(el => el === document.activeElement), true);
      if (mobile) assert.equal(await drawer.isVisible(), true);
      await trigger.click();
      const sort = picker.getByLabel('정렬');
      await sort.selectOption('recent');
      assert.deepEqual(await names(), ['🟧 [메인] orange-beaver', 'Codex', 'Claude Code', 'pi · 키 변경', 'pi · 빈 목록', 'pi · WSL']);
      await sort.selectOption('attention');
      await page.screenshot({ path: join(evidence, mobile ? 'mobile.png' : 'desktop.png') });
      const machine = picker.getByLabel('머신');
      const project = picker.getByLabel('프로젝트');
      const state = picker.getByLabel('상태');
      await search.fill('PI 키');
      await project.selectOption('키 설정');
      await machine.selectOption('review');
      await state.selectOption('working');
      assert.deepEqual(await names(), []);
      await picker.getByRole('button', { name: '필터 지우기' }).click();
      assert.deepEqual(await names(), attention);
      assert.equal(await search.evaluate(el => el === document.activeElement), true);
      await search.fill('PI 키');
      await project.selectOption('키 설정');
      await machine.selectOption('review');
      await state.selectOption('idle');
      assert.deepEqual(await names(), ['pi · 키 변경']);
      await rows.getByText('pi · 키 변경', { exact: true }).click();
      await picker.waitFor({ state: 'hidden' });
      if (mobile) await drawer.waitFor({ state: 'hidden' });
      await connection.waitFor();
      assert.deepEqual(await page.evaluate(() => Reflect.get(window, 'attached')), { host: 'review', terminal: 'vt-p1' });
      assert.equal(await page.locator('#pane-title').textContent(), 'pi · 키 변경');
      assert.equal(await page.locator('.pane-choice[aria-current="true"] .choice-name').textContent(), 'pi · 키 변경');
    } finally { await page.close(); }
  }
  console.log('Agent picker: desktop/mobile entry, keyboard dismissal, both sorts, intersecting filters and exact same-ID remote selection');
}
