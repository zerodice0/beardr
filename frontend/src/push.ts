import { byId } from './editor.ts';

const workerPath = '/sw.js';
const api = '/api/push/subscribe';

class PushError extends Error {
  constructor(readonly status: number) { super(`Push request failed (${status})`); }
}

async function request(path: string, method = 'GET', body?: unknown) {
  // The gateway session token is an HttpOnly cookie. Never copy it into JS
  // or send it to the browser vendor's push service.
  const response = await fetch(path, {
    method, credentials: 'same-origin', signal: AbortSignal.timeout(15000),
    ...(body === undefined ? {} : { headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) }),
  });
  if (!response.ok) throw new PushError(response.status);
  return response;
}

function applicationKey(encoded: string) {
  const raw = atob(encoded.replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(raw, char => char.charCodeAt(0));
}

function within<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = window.setTimeout(() => reject(new Error('Service worker activation timed out')), ms);
    void promise.then(resolve, reject).finally(() => window.clearTimeout(timer));
  });
}

export function bindPushSettings() {
  const section = byId('push-settings');
  const toggle = byId<HTMLButtonElement>('push-toggle');
  const status = byId('push-status');
  section.hidden = false;
  if (!isSecureContext || !('serviceWorker' in navigator) || !('PushManager' in window) || !('Notification' in window)) {
    status.textContent = '이 브라우저에서는 웹 알림을 사용할 수 없습니다.';
    return;
  }
  let registration: ServiceWorkerRegistration | undefined;
  let enabled = false;
  function render() {
    toggle.textContent = enabled ? '알림 끄기' : '알림 켜기';
  }
  void (async () => {
    try {
      await navigator.serviceWorker.register(workerPath, { updateViaCache: 'none' });
      registration = await within(navigator.serviceWorker.ready, 8000);
      enabled = Boolean(await registration.pushManager.getSubscription());
      render();
      toggle.disabled = false;
    } catch {
      status.textContent = '웹 알림을 준비하지 못했습니다. 페이지를 새로고침해 다시 시도하세요.';
    }
  })();

  toggle.addEventListener('click', () => {
    if (!registration || toggle.disabled) return;
    const manager = registration.pushManager;
    toggle.disabled = true;
    status.textContent = '';
    void (async () => {
      try {
        if (enabled) {
          const subscription = await manager.getSubscription();
          if (subscription) {
            await request(api, 'DELETE', { endpoint: subscription.endpoint });
            await subscription.unsubscribe();
          }
          enabled = false;
          status.textContent = '이 브라우저에서 알림을 껐습니다.';
          return;
        }
        // Ask before any network or worker wait so the click still counts as
        // user activation in browsers that require it.
        const permission = Notification.permission === 'granted' ? 'granted' : await Notification.requestPermission();
        if (permission !== 'granted') {
          status.textContent = '알림을 받으려면 브라우저에서 이 사이트의 알림을 허용하세요.';
          return;
        }
        const { publicKey } = await (await request('/api/push/vapid-public-key')).json() as { publicKey: string };
        const key = applicationKey(publicKey);
        const subscribe = () => manager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
        let subscription = await manager.getSubscription() ?? await subscribe();
        const register = () => request(api, 'POST', { subscription: subscription.toJSON(), test: true });
        try {
          const oldKey = subscription.options.applicationServerKey;
          if (oldKey && (oldKey.byteLength !== key.length || new Uint8Array(oldKey).some((byte, index) => byte !== key[index]))) {
            await request(api, 'DELETE', { endpoint: subscription.endpoint });
            await subscription.unsubscribe();
            subscription = await subscribe();
          }
          try { await register(); } catch (error) {
            if (!(error instanceof PushError) || (error.status !== 410 && error.status !== 409)) throw error;
            await subscription.unsubscribe();
            subscription = await subscribe();
            await register();
          }
          enabled = true;
          status.textContent = '알림을 켰습니다. 시험 알림을 보냈습니다.';
        } catch (error) {
          // A failed delivery does not roll back a successful registration.
          if (error instanceof PushError && error.status === 502) {
            enabled = true;
            status.textContent = '알림을 켰지만 시험 알림을 보내지 못했습니다.';
          } else {
            await subscription.unsubscribe().catch(() => undefined);
            throw error;
          }
        }
      } catch {
        status.textContent = '알림 설정을 바꾸지 못했습니다. 연결을 확인한 뒤 다시 시도하세요.';
      } finally {
        render();
        toggle.disabled = false;
      }
    })();
  });
}

export type PushSelection = { machineId: string; paneId: string };

function selection(machineId: unknown, paneId: unknown): PushSelection | undefined {
  if (typeof machineId !== 'string' || !machineId || machineId.length > 128 ||
      typeof paneId !== 'string' || !paneId || paneId.length > 128) return undefined;
  return { machineId, paneId };
}

export function listenForPushSelection(choose: (pane: PushSelection) => void) {
  const url = new URL(location.href);
  if (url.searchParams.has('push-machine') || url.searchParams.has('push-pane')) {
    const pane = selection(url.searchParams.get('push-machine'), url.searchParams.get('push-pane'));
    url.searchParams.delete('push-machine');
    url.searchParams.delete('push-pane');
    history.replaceState(history.state, '', url);
    if (pane) choose(pane);
  }
  navigator.serviceWorker?.addEventListener('message', event => {
    const source = event.source;
    if (!source || !('scriptURL' in source) || source.scriptURL !== new URL(workerPath, location.origin).href || event.data?.type !== 'select-pane') return;
    const pane = selection(event.data.machineId, event.data.paneId);
    if (pane) choose(pane);
  });
}
