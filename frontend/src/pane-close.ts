import { actions } from './herdr-commands.ts';
import { displayText, tabName, workspaceName } from './pane-display.ts';
import { hostAllowsPane, type CloseTarget, type HostStatus, type PaneInfo } from './transport.ts';

const paneLabel = (pane: PaneInfo) => displayText(pane.label, 80) || pane.paneId;
const tabLabel = (pane: PaneInfo) => tabName(pane.tab) || displayText(pane.tab.label, 80) || '이름 없는 탭';
const program = (pane: PaneInfo) => displayText(pane.agent, 48);
const sameHost = (a: PaneInfo, b: PaneInfo) => a.host.id === b.host.id;
const sameTab = (a: PaneInfo, b: PaneInfo) => sameHost(a, b) && a.tab.id === b.tab.id;
const sameWorkspace = (a: PaneInfo, b: PaneInfo) => sameHost(a, b) && a.workspace.id === b.workspace.id;

export function confirmedTarget(pane: PaneInfo, kind: CloseTarget['kind'], panes: readonly PaneInfo[]): CloseTarget {
  return kind === 'pane' ? { kind, hostId: pane.host.id, paneId: pane.paneId, terminalId: pane.terminalId }
    : { kind, hostId: pane.host.id, tabId: pane.tab.id, terminalIds: panes.filter(p => sameTab(p, pane)).map(p => p.terminalId) };
}

export function replacementPane(closed: PaneInfo, panes: readonly PaneInfo[], hosts?: readonly HostStatus[]) {
  const reachable = panes.filter(pane => hostAllowsPane(pane.host.id, hosts));
  return reachable.find(pane => sameTab(pane, closed)) ?? reachable.find(pane => sameWorkspace(pane, closed))
    ?? reachable.find(pane => sameHost(pane, closed)) ?? reachable[0];
}

function element<K extends keyof HTMLElementTagNameMap>(tag: K, text = '', cls = '') {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = cls;
  return node;
}

function button(text: string, cls = '') {
  const node = element('button', text, cls);
  node.type = 'button';
  return node;
}

export function createPaneClose({ getPanes, close, getPrograms, beforeOpen, restoreFocus, canClose, canAdd, add }: {
  canClose: () => boolean;
  canAdd: () => boolean;
  add: (pane: PaneInfo, action: 'new-tab' | 'split-right' | 'split-down') => void;
  getPanes: () => PaneInfo[];
  close: (target: CloseTarget) => Promise<void>;
  getPrograms: (target: CloseTarget) => Promise<Record<string, string>> | undefined;
  beforeOpen: () => void;
  restoreFocus: (trigger: HTMLElement) => void;
}) {
  const sheet = element('dialog', '', 'pane-close-sheet');
  const confirm = element('dialog', '', 'pane-close-confirm');
  const notify = element('p', '', 'pane-close-result');
  notify.setAttribute('role', 'status');
  notify.hidden = true;
  document.body.append(sheet, confirm, notify);
  sheet.setAttribute('aria-labelledby', 'pane-close-sheet-title');
  confirm.setAttribute('role', 'alertdialog');
  confirm.setAttribute('aria-labelledby', 'pane-close-title');
  confirm.setAttribute('aria-describedby', 'pane-close-warning');
  let trigger: HTMLElement | undefined;
  let sending = false;
  let noticeTimer: number | undefined;
  function notice(text: string) {
    window.clearTimeout(noticeTimer);
    const drawer = document.getElementById('pane-drawer') as HTMLDialogElement | null;
    (drawer?.open ? drawer : document.body).append(notify);
    notify.textContent = text;
    notify.hidden = !text;
    if (text) noticeTimer = window.setTimeout(() => { notify.hidden = true; }, 8000);
  }
  function dismiss(dialog: HTMLDialogElement) {
    dialog.close();
    if (trigger) restoreFocus(trigger);
    trigger = undefined;
  }
  for (const dialog of [sheet, confirm]) {
    dialog.addEventListener('cancel', event => { event.preventDefault(); dismiss(dialog); });
  }
  function fresh(pane: PaneInfo) {
    return getPanes().find(other => sameHost(other, pane) && other.terminalId === pane.terminalId);
  }
  function place(pane: PaneInfo, includeTab: boolean) {
    return [displayText(pane.host.label, 80) || pane.host.id, workspaceName(pane.workspace),
      ...(includeTab ? [tabLabel(pane)] : [])].join(' › ');
  }
  function readPrograms(target: CloseTarget, update: (programs: Record<string, string>) => void) {
    void getPrograms(target)?.then(programs => { if (programs) update(programs); }).catch(() => {});
  }
  function displayedProgram(pane: PaneInfo, programs: Record<string, string>) {
    return program(pane) || (Object.hasOwn(programs, pane.terminalId) ? displayText(programs[pane.terminalId], 48) : '');
  }
  function openConfirm(pane: PaneInfo, kind: CloseTarget['kind']) {
    const isTab = kind === 'tab';
    const panes = getPanes();
    const members = isTab ? panes.filter(other => sameTab(other, pane)) : [pane];
    const target = confirmedTarget(pane, kind, panes);
    const title = element('h2', isTab ? '탭을 닫을까요?' : 'pane을 닫을까요?');
    title.id = 'pane-close-title';
    const targetInfo = element('div', '', 'close-target');
    targetInfo.append(element('b', isTab ? tabLabel(pane) : paneLabel(pane)), element('span', place(pane, !isTab)));
    const warning = element('p');
    warning.id = 'pane-close-warning';
    const programRows: { pane: PaneInfo; name: HTMLElement }[] = [];
    if (isTab) {
      const list = element('ul');
      list.setAttribute('role', 'list');
      for (const member of members) {
        const item = element('li');
        const name = element('span', '', 'close-program');
        item.append(element('span', paneLabel(member)), name);
        programRows.push({ pane: member, name });
        list.append(item);
      }
      targetInfo.append(list);
    }
    function renderPrograms(programs: Record<string, string>) {
      warning.replaceChildren();
      if (isTab) {
        const all = members.length === 1 ? '' : ' 모두';
        warning.append('이 탭의 ', element('strong', `pane ${members.length}개`), `가${all} 닫히고, 안에서 실행 중인 프로그램도 종료됩니다.`);
        for (const row of programRows) {
          row.name.textContent = displayedProgram(row.pane, programs);
          row.name.hidden = !row.name.textContent;
        }
      } else {
        const name = displayedProgram(pane, programs);
        if (name) warning.append('이 pane에서 실행 중인 ', element('strong', name), ' 프로그램도 종료됩니다.');
        else warning.textContent = '이 pane을 닫으면 안에서 실행 중인 프로그램도 종료됩니다.';
      }
      warning.append(element('span', '되돌릴 수 없습니다.', 'close-irreversible'));
    }
    renderPrograms({});
    if (members.some(member => !program(member))) readPrograms(target, programs => {
      if (confirm.open && warning.isConnected) renderPrograms(programs);
    });
    const cancel = button('취소');
    cancel.onclick = () => dismiss(confirm);
    const submit = button(isTab ? '탭 닫기' : 'pane 닫기', 'close-danger');
    submit.onclick = () => {
      if (sending) return;
      sending = true;
      dismiss(confirm);
      void close(target).then(() => notice(isTab ? '탭을 닫았습니다.' : 'pane을 닫았습니다.'),
        (error: unknown) => notice(error instanceof Error ? error.message : '닫기 결과를 확인하지 못했습니다. 목록을 확인하세요.'))
        .finally(() => { sending = false; });
    };
    const actions = element('div', '', 'close-buttons');
    actions.append(cancel, submit);
    confirm.replaceChildren(title, targetInfo, warning, actions);
    if (sheet.open) sheet.close();
    confirm.showModal();
    cancel.focus();
  }
  return {
    notice,
    dismissUnsupported() {
      if (sheet.open && ((!canAdd() && sheet.querySelector('.pane-add')) ||
          (!canClose() && sheet.querySelector('.close-action')))) dismiss(sheet);
      if (confirm.open && !canClose()) dismiss(confirm);
    },
    open(pane: PaneInfo, source: HTMLElement, sheetFirst: boolean) {
      if (sheet.open || confirm.open || sending) return false;
      const current = fresh(pane);
      if (!current) return false;
      trigger = source;
      beforeOpen();
      notice('');
      if (sheetFirst) {
        const who = element('div', '', 'close-who');
        const name = element('b', paneLabel(current));
        name.id = 'pane-close-sheet-title';
        who.append(name, element('span', place(current, true)));
        const paneProgram = element('span', '', 'close-meta');
        const showProgram = (programName: string) => { paneProgram.textContent = programName ? `${programName} 종료` : ''; };
        showProgram(program(current));
        if (canClose() && !program(current)) readPrograms(confirmedTarget(current, 'pane', getPanes()), programs => {
          if (sheet.open && paneProgram.isConnected) showProgram(displayedProgram(current, programs));
        });
        const action = (kind: CloseTarget['kind'], icon: string, label: string, detail: HTMLElement) => {
          const control = button('', 'close-action');
          const mark = element('span', icon, 'close-icon');
          mark.setAttribute('aria-hidden', 'true');
          control.append(mark, element('span', label), detail);
          control.onclick = () => {
            const newest = fresh(current);
            if (newest && (kind === 'pane' || sameTab(current, newest))) openConfirm(newest, kind);
            else { dismiss(sheet); notice('닫으려는 대상이 바뀌었습니다. 목록에서 다시 확인하세요.'); }
          };
          return control;
        };
        const count = getPanes().filter(other => sameTab(current, other)).length;
        const cancel = button('취소', 'close-cancel');
        cancel.onclick = () => dismiss(sheet);
        const grab = element('div', '', 'close-grab');
        grab.setAttribute('aria-hidden', 'true');
        sheet.replaceChildren(grab, who);
        if (canAdd()) {
          const group = element('div', '', 'pane-add');
          for (const command of ['new-tab', 'split-right', 'split-down'] as const) {
            const control = button(actions[command], 'close-action');
            control.onclick = () => {
              dismiss(sheet);
              add(current, command);
            };
            group.append(control);
          }
          sheet.append(group);
        }
        if (canClose()) sheet.append(action('pane', '×', 'pane 닫기', paneProgram),
          action('tab', '▣', '탭 닫기', element('span', `${tabLabel(current)} · pane ${count}개`, 'close-meta')));
        sheet.append(cancel);
        sheet.showModal();
        cancel.focus();
      } else openConfirm(current, 'pane');
      return true;
    },
  };
}

export function bindPaneCloseGesture(row: HTMLButtonElement, open: () => boolean) {
  let press: { id: number; x: number; y: number; timer: number } | undefined;
  let suppress = false;
  const cancel = () => { window.clearTimeout(press?.timer); press = undefined; };
  row.addEventListener('pointerdown', event => {
    cancel();
    suppress = false;
    if (!event.isPrimary || event.button !== 0 || event.pointerType === 'mouse') return;
    press = { id: event.pointerId, x: event.clientX, y: event.clientY, timer: window.setTimeout(() => {
      if (row.isConnected && open()) suppress = true;
    }, 500) };
  });
  row.addEventListener('pointermove', event => {
    if (press?.id === event.pointerId && Math.hypot(event.clientX - press.x, event.clientY - press.y) > 8) cancel();
  });
  for (const event of ['pointerup', 'pointercancel', 'pointerleave']) row.addEventListener(event, cancel);
  row.addEventListener('contextmenu', event => {
    event.preventDefault();
    cancel();
    if (open()) suppress = true;
  });
  row.addEventListener('keydown', event => {
    if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
      event.preventDefault();
      open();
    }
  });
  // touchend still targets the pressed row, but its synthesized click can hit the new sheet.
  row.addEventListener('touchend', event => {
    if (suppress && event.cancelable) event.preventDefault();
  }, { passive: false });
  row.addEventListener('click', event => {
    if (suppress && event.detail > 0) {
      event.stopImmediatePropagation();
      event.preventDefault();
    }
  });
}
