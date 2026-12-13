import { byId } from './editor.ts';
import { apiRequest, GatewayError, retryIdentityRead } from './web-transport.ts';

export type Access = ({ role: 'owner' } | { role: 'device'; deviceId: string }) & {
  ownerAutoAuth?: boolean;
  canManageDevices?: boolean;
  capabilities?: string[];
};
interface Device {
  id: string;
  label: string;
  createdAt: number;
  kind?: 'app' | 'web';
  path?: 'tailscale' | 'lan' | 'proxy';
  lastUsedAt?: number;
}

export function normalizeCode(text: string): string | undefined {
  const code = text.replace(/[\s-]/g, '');
  return /^[0-9]{6}$/.test(code) ? code : undefined;
}

export function takePairSecret(): string | undefined {
  const url = new URL(location.href);
  const fragment = new URLSearchParams(url.hash.slice(1));
  const values = fragment.getAll('pair');
  if (values.length === 0) return;
  fragment.delete('pair');
  url.hash = fragment.toString();
  history.replaceState(history.state, '', url);
  const secret = values[0];
  if (values.length === 1 && secret?.length === 32 && /^[A-Za-z0-9_-]+$/.test(secret)) return secret;
}

export async function currentAccess(signal?: AbortSignal): Promise<Access | null> {
  try {
    const access: Access = await (await retryIdentityRead(() => apiRequest('session', { signal }), signal)).json();
    if (access?.role === 'owner' || (access?.role === 'device' && typeof access.deviceId === 'string')) return access;
    throw new Error('게이트웨이의 인증 응답을 확인할 수 없습니다.');
  } catch (error) {
    if (error instanceof GatewayError && error.status === 401) return null;
    throw error;
  }
}

function deviceLabel(): string {
  const ua = navigator.userAgent;
  const os = /iPhone/.test(ua) ? 'iPhone' : /iPad/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)
    ? 'iPad' : /Android/.test(ua) ? 'Android' : /Macintosh/.test(ua) ? 'Mac' : /Windows/.test(ua) ? 'Windows'
      : /Linux/.test(ua) ? 'Linux' : '';
  const browser = /Edg(?:A|iOS)?\//.test(ua) ? 'Edge' : /(?:Firefox|FxiOS)\//.test(ua) ? 'Firefox'
    : /(?:Chrome|Chromium|CriOS)\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : '브라우저';
  return [os, browser].filter(Boolean).join(' / ');
}

export function waitForPairing(initialSecret?: string): Promise<Access> {
  const title = byId('access-title');
  const form = byId<HTMLFormElement>('pair-form');
  const input = byId<HTMLInputElement>('pair-code');
  const submit = byId<HTMLButtonElement>('pair-submit');
  const errorNotice = byId('pair-error');
  const progress = byId('pair-status');
  let busy = false;
  let retryAt = 0;
  let queuedSecret = initialSecret;
  title.textContent = '기기 페어링';
  byId('access-status').hidden = true;
  form.hidden = false;
  input.value = '';

  return new Promise(resolve => {
    function setError(text: string, invalid = false) {
      errorNotice.textContent = text;
      if (invalid) {
        input.setAttribute('aria-invalid', 'true');
        input.select();
      } else input.removeAttribute('aria-invalid');
    }
    async function pair() {
      if (busy) return;
      const secret = queuedSecret;
      queuedSecret = undefined;
      if (!secret && Date.now() < retryAt) return;
      const code = secret ? undefined : normalizeCode(input.value);
      if (!secret && !code) {
        setError('코드의 숫자 6자리를 모두 입력하세요.', true);
        input.focus();
        return;
      }
      busy = true;
      submit.disabled = input.readOnly = true;
      setError('');
      progress.textContent = '페어링을 확인하고 있습니다.';
      let invalid = false;
      let problem = '';
      try {
        await apiRequest('devices/pair', {
          method: 'POST', headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ code, secret, label: deviceLabel() }),
        });
        const access = await currentAccess();
        if (access) {
          window.removeEventListener('hashchange', newSecret);
          queuedSecret = undefined;
          input.value = '';
          resolve(access);
          return;
        }
        problem = '인증이 저장되지 않았습니다. 브라우저에서 쿠키를 허용한 뒤 다시 페어링하세요.';
      } catch (error) {
        if (error instanceof GatewayError && error.code === 'invalid_code') {
          invalid = true;
          const left = error.attemptsRemaining;
          problem = left === 0 ? '코드를 더 이상 사용할 수 없습니다. PC의 herdr에서 beardr: Phone setup을 열어 새 직접 입력 코드를 발급하세요.'
            : left === undefined ? '코드가 틀렸거나 만료되었습니다. PC에서 코드를 확인하세요.'
              : `코드가 틀렸습니다. ${left}회 더 시도할 수 있습니다.`;
        } else if (error instanceof GatewayError && error.code === 'pairing_not_open') {
          problem = 'PC의 herdr에서 beardr: Phone setup을 열어 새 QR이나 직접 입력 코드를 발급한 뒤 다시 시도하세요.';
        } else if (error instanceof GatewayError && error.code === 'invalid_qr_secret') {
          problem = 'QR을 더 이상 사용할 수 없습니다. PC의 herdr에서 beardr: Phone setup을 열어 새 QR을 스캔하세요.';
        } else if (error instanceof GatewayError && error.status === 429 && secret) {
          problem = 'Tailscale 신원 조회가 제한되었습니다. 잠시 후 QR을 다시 스캔하세요.';
        } else if (error instanceof GatewayError && error.status === 429) {
          const seconds = error.retryAfter ?? 1;
          retryAt = Date.now() + seconds * 1000;
          problem = '시도 횟수가 제한되었습니다.';
          progress.textContent = `${seconds}초 뒤에 다시 시도할 수 있습니다.`;
          window.setTimeout(() => {
            if (!busy) {
              submit.disabled = false;
              progress.textContent = '다시 시도할 수 있습니다.';
            }
          }, seconds * 1000);
        } else if (error instanceof GatewayError && error.status === 401) {
          problem = '이 기기의 Tailscale 신원을 확인할 수 없습니다. 연결 상태를 확인하세요.';
        } else problem = '페어링을 완료하지 못했습니다. 연결 상태를 확인하고 다시 시도하세요.';
      } finally {
        busy = false;
        input.readOnly = false;
        if (Date.now() >= retryAt) {
          submit.disabled = false;
          progress.textContent = '';
        }
      }
      setError(problem, invalid);
      if (queuedSecret) void pair();
    }
    function newSecret() {
      const secret = takePairSecret();
      if (!secret) return;
      queuedSecret = secret;
      void pair();
    }
    window.addEventListener('hashchange', newSecret);
    input.addEventListener('input', () => setError(''));
    form.addEventListener('submit', event => { event.preventDefault(); void pair(); });
    if (queuedSecret) void pair();
    else input.focus();
  });
}

export function showDeviceAccess(access: Access | null) {
  const status = byId('owner-auth-status');
  status.hidden = false;
  const enabled = access?.ownerAutoAuth;
  const state = enabled === true ? '켜짐' : enabled === false ? '꺼짐' : '확인할 수 없음';
  const warning = enabled === true
    ? ' 주의: 같은 Tailscale 계정에서 자동 인증 대상인 휴대전화나 컴퓨터의 앱은 브라우저가 아니어도 페어링 없이 셸에 접근할 수 있습니다.'
    : '';
  status.textContent = `Tailscale 소유자 자동 인증: ${state}. 호스트에서만 바꿀 수 있습니다.${warning}`;
  byId('manage-devices').hidden = access?.canManageDevices !== true;
}

export function manageDevices() {
  const trigger = byId<HTMLButtonElement>('manage-devices');
  const dialog = byId<HTMLDialogElement>('devices-dialog');
  const closer = byId<HTMLButtonElement>('close-devices');
  const list = byId<HTMLUListElement>('devices-list');
  const status = byId('devices-status');
  const confirm = byId<HTMLDialogElement>('revoke-dialog');
  const form = byId<HTMLFormElement>('revoke-form');
  const cancel = byId<HTMLButtonElement>('cancel-revoke');
  const run = byId<HTMLButtonElement>('confirm-revoke');
  const revokeError = byId('revoke-error');
  let pending: { device: Device; row: HTMLLIElement; button: HTMLButtonElement } | undefined;
  let revoking = false;
  let generation = 0;
  const dates = new Intl.DateTimeFormat(document.documentElement.lang, { dateStyle: 'medium' });

  function deviceRow(device: Device) {
    const row = document.createElement('li');
    const info = document.createElement('div');
    const name = document.createElement('strong');
    name.textContent = device.label;
    const created = document.createElement('small');
    created.textContent = `연결한 날: ${dates.format(device.createdAt * 1000)}`;
    info.append(name, created);
    if (device.kind) {
      const scope = document.createElement('small');
      const paths = { tailscale: 'Tailscale', lan: 'LAN', proxy: '프록시' };
      const kind = device.kind === 'app' ? '앱' : '웹';
      scope.textContent = device.path ? `${kind} · ${paths[device.path]}` : kind;
      info.append(scope);
    }
    if (device.lastUsedAt !== undefined) {
      const used = document.createElement('small');
      used.textContent = `마지막 사용: ${dates.format(device.lastUsedAt * 1000)}`;
      info.append(used);
    }
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = '해지';
    button.setAttribute('aria-label', `${device.label} 기기 해지`);
    button.setAttribute('aria-haspopup', 'dialog');
    button.addEventListener('click', () => {
      pending = { device, row, button };
      byId('revoke-info').textContent = `${device.label} 기기의 연결을 끊습니다. 다시 연결하려면 새 QR 또는 직접 입력 코드로 페어링해야 합니다.`;
      revokeError.textContent = '';
      confirm.showModal();
    });
    row.append(info, button);
    return row;
  }

  trigger.addEventListener('click', async () => {
    const ticket = ++generation;
    list.replaceChildren();
    status.textContent = '기기 목록을 불러오는 중입니다.';
    dialog.showModal();
    try {
      const { devices }: { devices: Device[] } = await (await apiRequest('devices')).json();
      if (ticket !== generation || !dialog.open) return;
      list.append(...devices.map(deviceRow));
      status.textContent = devices.length ? '' : '아직 페어링한 기기가 없습니다. PC의 herdr에서 beardr: Phone setup을 열어 기기를 연결하세요.';
    } catch {
      if (ticket === generation && dialog.open) status.textContent = '기기 목록을 불러오지 못했습니다. 창을 닫고 다시 열어 보세요.';
    }
  });
  closer.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => trigger.focus());
  confirm.addEventListener('close', () => {
    (pending?.button.isConnected ? pending.button : closer).focus();
    pending = undefined;
  });
  confirm.addEventListener('cancel', event => { if (revoking) event.preventDefault(); });
  form.addEventListener('submit', async event => {
    if (event.submitter !== run) return;
    event.preventDefault();
    if (!pending || revoking) return;
    const { device, row } = pending;
    revokeError.textContent = '기기를 해지하고 있습니다.';
    revoking = cancel.disabled = run.disabled = true;
    let result = '기기를 해지했습니다.';
    try { await apiRequest(`devices/${encodeURIComponent(device.id)}`, { method: 'DELETE' }); }
    catch (error) {
      if (error instanceof GatewayError && error.status === 404) result = '이미 해지된 기기입니다.';
      else {
        revokeError.textContent = '기기를 해지하지 못했습니다. 다시 시도하세요.';
        return;
      }
    } finally {
      revoking = cancel.disabled = run.disabled = false;
      run.focus();
    }
    row.remove();
    status.textContent = list.children.length ? result : `${result} 페어링된 기기가 없습니다.`;
    confirm.close();
  });
}
