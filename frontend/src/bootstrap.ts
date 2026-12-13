import { byId } from './editor.ts';
import { showStartupError, start } from './main.ts';
import { markAutomaticReload, takeAutomaticReload } from './reload-intent.ts';
import { type Access, currentAccess, manageDevices, showDeviceAccess, takePairSecret, waitForPairing } from './web-access.ts';
import { WebSocketTransport } from './web-transport.ts';

function showWorkbench() {
  byId('access-screen').hidden = true;
  byId('workbench').hidden = false;
  byId('pane-toggle').hidden = false;
}

async function timedAccess(controller = new AbortController()) {
  const timer = setTimeout(() => controller.abort(), 3000);
  try {
    return await currentAccess(controller.signal);
  } finally {
    clearTimeout(timer);
  }
}

function identity(access: Access) {
  return JSON.stringify([access.role, access.role === 'device' && access.deviceId, access.ownerAutoAuth, access.canManageDevices]);
}

async function boot() {
  const automaticReload = takeAutomaticReload(history);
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
  const transport = new WebSocketTransport(access.capabilities, identity(access));
  let accessGeneration = 0;
  async function refreshAccess(controller?: AbortController) {
    const generation = ++accessGeneration;
    const next = await timedAccess(controller);
    if (generation === accessGeneration) transport.updateCapabilities(next?.capabilities, next ? identity(next) : undefined);
    return next;
  }
  await start(transport, {
    automaticReload,
    onSettingsOpen() {
      settingsRefresh?.abort();
      const refresh = new AbortController();
      settingsRefresh = refresh;
      void refreshAccess(refresh).catch(() => null)
        .then(next => { if (settingsRefresh === refresh) showDeviceAccess(next); });
    },
    async checkAccess(controller) {
      const next = await refreshAccess(controller);
      if (next) return true;
      markAutomaticReload(history);
      location.reload();
      return false;
    },
  }).catch(showStartupError);
}

void boot().catch(() => {
  byId('access-status').hidden = false;
  byId('access-status').textContent = '게이트웨이에 연결할 수 없습니다. PC의 게이트웨이와 Tailscale 연결을 확인한 뒤 새로고침하세요.';
});
