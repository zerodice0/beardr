import { byId } from './editor.ts';
import { showStartupError, start } from './main.ts';
import { currentAccess, manageDevices, showDeviceAccess, takePairSecret, waitForPairing } from './web-access.ts';
import { WebSocketTransport } from './web-transport.ts';

function showWorkbench() {
  byId('access-screen').hidden = true;
  byId('workbench').hidden = false;
  byId('pane-toggle').hidden = false;
}

async function boot() {
  const qrSecret = takePairSecret();
  const mode = new URLSearchParams(location.search).get('transport');
  const demo = mode === 'fake' || (import.meta.env.DEV && mode !== 'websocket');
  if (demo) {
    const { FakeTransport } = await import('./fake-transport.ts');
    byId('demo-badge').hidden = false;
    showWorkbench();
    await start(new FakeTransport(), { demo: true }).catch(showStartupError);
    return;
  }
  // An explicit QR setup also pairs an automatically authenticated owner.
  const access = qrSecret ? await waitForPairing(qrSecret) : await currentAccess() ?? await waitForPairing();
  showWorkbench();
  manageDevices();
  showDeviceAccess(access);
  let settingsRefresh: AbortController | undefined;
  await start(new WebSocketTransport(), {
    onSettingsOpen() {
      settingsRefresh?.abort();
      const refresh = new AbortController();
      settingsRefresh = refresh;
      void currentAccess(AbortSignal.any([refresh.signal, AbortSignal.timeout(3000)])).catch(() => null)
        .then(next => { if (!refresh.signal.aborted) showDeviceAccess(next); });
    },
    async checkAccess() {
      if (await currentAccess(AbortSignal.timeout(3000))) return true;
      location.reload();
      return false;
    },
  }).catch(showStartupError);
}

void boot().catch(() => {
  byId('access-status').hidden = false;
  byId('access-status').textContent = '게이트웨이에 연결할 수 없습니다. PC의 게이트웨이와 Tailscale 연결을 확인한 뒤 새로고침하세요.';
});
