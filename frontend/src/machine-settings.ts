import { byId } from './editor.ts';
import { apiRequest, GatewayError } from './web-transport.ts';

type Readiness = { status: 'unchecked' | 'pending' | 'ready' } | { status: 'failed'; code: string; help: string };

interface Destination { target: string; session: string }

interface Machine {
  id: string;
  label: string;
  enabled: boolean;
  shared: boolean;
  legacy: boolean;
  saved: boolean;
  readiness: Readiness;
  destination: Destination | null;
  needsApproval: boolean;
  destinationChanged: boolean;
}
interface Catalog { canManage: boolean; machines: Machine[] }

const fixes: Record<string, string> = {
  unknown_host: 'herdr에 저장된 머신인지 확인하세요.',
  machine_profile_disabled: 'herdr에서 머신 프로필을 활성화하세요.',
  machine_catalog_unavailable: '호스트에서 herdr machine list --json이 실행되는지 확인하세요.',
  machine_policy_invalid: '호스트에서 machines.json의 권한(0600)과 이전 공유 설정을 확인하세요.',
  machine_shared_by_env: '호스트의 BEARDR_ALLOWED_MACHINES에서 이 머신의 ID를 빼세요.',
  machine_check_busy: '다른 준비 점검이 끝난 뒤 다시 시도하세요.',
  machine_check_timeout: 'SSH 대상에 연결할 수 있는지 확인하고 다시 점검하세요.',
  machine_policy_changed: '점검 중 공유 설정이 바뀌었습니다. 설정 화면을 다시 열고 확인하세요.',
  machine_admin_required: '호스트에서 이 기기에 관리자 표시를 붙이세요.',
  machine_share_confirmation_required: '경고를 확인한 뒤 공유를 켜세요.',
  machine_unavailable: '호스트에서 SSH 대상에 연결할 수 있는지 확인하세요.',
  machine_auth_required: '게이트웨이 계정에서 암호 입력 없이 인증할 수 있도록 키나 SSH 에이전트를 설정하세요.',
  machine_host_key_error: 'SSH 호스트 키를 확인하고 게이트웨이 계정의 known_hosts에 등록하세요.',
  machine_ssh_unsupported: '게이트웨이 호스트에 OpenSSH 8.7 이상을 설치하세요.',
  machine_herdr_missing: '원격 머신에 herdr 0.9.5를 설치하세요.',
  machine_herdr_unsupported: '원격 머신에 herdr 0.9.5를 설치하고 해당 버전으로 세션을 시작하세요.',
  machine_named_session_required: '원격 머신에서 이름 있는 herdr 세션을 시작하고 프로필에서 선택하세요.',
  machine_streamlocal_unavailable: 'sshd의 AllowStreamLocalForwarding, SSH 키 제한과 herdr 소켓을 확인하세요.',
  machine_target_changed: '저장된 SSH 대상과 세션을 다시 확인한 뒤 공유를 켜세요.',
  machine_session_refused: 'SSH 서버의 새 세션 한도를 확인하세요.',
  machine_incompatible: '저장한 SSH 대상과 herdr 설정을 확인하세요.',
};

function describeFailure(code: string, help: string) {
  return `${Object.hasOwn(fixes, code) ? fixes[code] : help} (${code})`;
}

function describeReadiness(readiness: Readiness) {
  if (readiness.status === 'failed') return describeFailure(readiness.code, readiness.help);
  if (readiness.status === 'unchecked') return '아직 점검하지 않았습니다.';
  return readiness.status === 'ready' ? '준비 조건을 모두 충족합니다.' : '준비 조건을 점검하고 있습니다.';
}

function problem(error: unknown) {
  if (error instanceof GatewayError) {
    return describeFailure(error.code, error.message);
  }
  return '게이트웨이 연결을 확인한 뒤 다시 시도하세요.';
}

export function bindMachineSettings() {
  const section = byId('machine-settings');
  const status = byId('machine-settings-status');
  const list = byId('machine-settings-list');
  const dialog = byId<HTMLDialogElement>('machine-share-dialog');
  const dialogInfo = byId('machine-share-info');
  let loadVersion = 0;
  const settings = byId('settings-screen');
  let pending = false;
  let poll: ReturnType<typeof setTimeout> | undefined;
  let waiting = false;
  let rows: ReturnType<typeof render>[] = [];
  let layout = '';

  function schedulePoll() {
    clearTimeout(poll);
    if (waiting && !pending && !settings.hidden) {
      poll = setTimeout(() => { if (!settings.hidden && !pending) void refresh(true); }, 1000);
    }
  }

  function render(machine: Machine, canManage: boolean) {
    const row = document.createElement('li');
    const title = document.createElement('strong');
    title.textContent = machine.label;
    const summary = document.createElement('p');
    const state = machine.shared ? '공유 중' : !machine.enabled && (machine.saved || machine.legacy) ? '공유 일시 중지 · 프로필 비활성 또는 없음'
      : machine.needsApproval ? 'SSH 대상 또는 세션 확인 필요' : '공유 안 함';
    const sources = [machine.legacy ? '호스트 설정에서 허용' : '', machine.saved ? '상태 파일에 저장' : ''].filter(Boolean);
    summary.textContent = [state, ...sources].join(' · ');
    if (machine.legacy) {
      summary.textContent += ' · 호스트 설정에서 ID를 빼면 이 허용이 끝납니다.';
    }
    const readiness = document.createElement('p');
    readiness.setAttribute('role', 'status');
    let readinessText = describeReadiness(machine.readiness);
    readiness.textContent = readinessText;
    const actions = document.createElement('div');
    const check = document.createElement('button');
    check.type = 'button';
    check.textContent = '준비 조건 점검';
    const toggle = document.createElement('button');
    toggle.type = 'button';
    toggle.textContent = '공유 끄기';
    const share = document.createElement('button');
    share.type = 'button';
    share.textContent = machine.needsApproval ? '다시 공유' : '공유 켜기';
    share.setAttribute('aria-haspopup', 'dialog');
    share.hidden = !canManage || (machine.shared && !machine.needsApproval) || !machine.destination;
    toggle.hidden = !canManage || !machine.saved || machine.legacy;
    check.disabled = !machine.enabled;
    const path = `machines/${encodeURIComponent(machine.id)}`;

    async function run(action: 'check' | 'share' | 'unshare') {
      if (pending) return;
      pending = check.disabled = toggle.disabled = share.disabled = true;
      ++loadVersion;
      clearTimeout(poll);
      readiness.textContent = action === 'unshare' ? '공유를 끄고 있습니다.' : '준비 조건을 점검하고 있습니다.';
      try {
        if (action === 'check') {
          await apiRequest(`${path}/check`, { method: 'POST' });
          readiness.textContent = readinessText = '준비 조건을 모두 충족합니다.';
        } else {
          await apiRequest(`${path}/share`, action === 'unshare' ? { method: 'DELETE' } : {
            method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ confirmed: true, destination: machine.destination }),
          });
          await refresh(false, machine.id, action === 'share' ? '공유를 켰습니다. 준비 조건을 모두 충족합니다.' : '공유를 껐습니다.');
        }
      } catch (error) {
        if (action === 'share' && error instanceof GatewayError && error.code === 'machine_target_changed') {
          await refresh(false, machine.id, problem(error));
        } else {
          readiness.textContent = readinessText = problem(error);
        }
      } finally {
        pending = false;
        check.disabled = !machine.enabled;
        toggle.disabled = share.disabled = false;
        schedulePoll();
      }
    }
    check.addEventListener('click', () => { void run('check'); });
    toggle.addEventListener('click', () => { void run('unshare'); });
    share.addEventListener('click', () => {
      if (pending || !machine.destination) return;
      const { target, session } = machine.destination;
      const changed = machine.destinationChanged ? 'SSH 대상 또는 이름 있는 세션이 바뀌었습니다. '
        : machine.needsApproval ? 'SSH 대상과 이름 있는 세션을 아직 승인하지 않았습니다. ' : '';
      const legacy = machine.legacy ? ' 호스트 설정으로 허용한 머신입니다. 지금 확인한 대상은 게이트웨이를 재시작할 때까지만 적용되며 상태 파일은 바뀌지 않습니다.' : '';
      dialogInfo.textContent = `${changed}“${machine.label}”의 공유를 켜면 페어링된 모든 기기가 이 머신의 셸에 접근할 수 있습니다. SSH 대상: ${target}, 세션: ${session}.${legacy}`;
      dialog.returnValue = '';
      dialog.addEventListener('close', () => {
        if (dialog.returnValue === 'confirm') void run('share');
      }, { once: true });
      dialog.showModal();
    });
    actions.append(check, share, toggle);
    row.append(title, summary, readiness, actions);
    return { row, readiness, update(next: Readiness) {
      const text = describeReadiness(next);
      if (text !== readinessText) readiness.textContent = readinessText = text;
    } };
  }

  async function refresh(schedule: boolean, changedId?: string, result?: string) {
    const version = ++loadVersion;
    if (!layout) status.textContent = '머신 목록을 불러오고 있습니다.';
    try {
      const catalog: Catalog = await (await apiRequest(schedule ? 'machines/refresh' : 'machines', schedule ? { method: 'POST' } : undefined)).json();
      if (version !== loadVersion) return;
      section.hidden = false;
      status.textContent = !catalog.canManage ? '공유를 바꾸려면 이 브라우저를 페어링하고 호스트에서 관리자 표시를 붙이세요.'
        : catalog.machines.length ? '' : 'herdr에 저장된 머신이 없습니다.';
      const nextLayout = JSON.stringify([catalog.canManage, catalog.machines.map(({ readiness: _readiness, ...machine }) => machine)]);
      if (layout === nextLayout) {
        catalog.machines.forEach((machine, index) => rows[index].update(machine.readiness));
      } else {
        layout = nextLayout;
        rows = catalog.machines.map(machine => render(machine, catalog.canManage));
        list.replaceChildren(...rows.map(({ row }) => row));
      }
      const changed = catalog.machines.findIndex(machine => machine.id === changedId);
      if (changed !== -1 && result) rows[changed].readiness.textContent = result;
      waiting = catalog.machines.some(machine => machine.readiness.status === 'pending');
      schedulePoll();
    } catch (error) {
      if (version !== loadVersion) return;
      waiting = false;
      layout = '';
      rows = [];
      list.replaceChildren();
      section.hidden = error instanceof GatewayError && error.code === 'machine_admin_required';
      status.textContent = problem(error);
    }
  }

  return () => {
    clearTimeout(poll);
    if (!pending) void refresh(true);
  };
}
