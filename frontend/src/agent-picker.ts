import { agentPickerKey, agentPickerRows, filterAgents, pickerStates, type AgentPickerFilters,
  type AgentPickerRow, type PickerState } from './agent-picker-model.ts';
import { createPreviewScope, type PreviewPoller } from './pane-preview.ts';
import type { HostStatus, PaneInfo } from './transport.ts';
import './agent-picker.css';

const stateLabels: Record<PickerState, string> = {
  blocked: '응답 필요', done: '미확인 완료', working: '작업 중', idle: '대기', unknown: '상태 알 수 없음',
};

export function createAgentPicker(trigger: HTMLButtonElement, options: {
  choose(pane: PaneInfo): void;
  beforeOpen(): void;
  refresh(): void;
  /** Live screen of each listed agent. Rows outside the viewport or the open dialog are not read. */
  previews?: PreviewPoller;
}) {
  const dialog = document.createElement('dialog');
  dialog.id = 'agent-picker';
  dialog.setAttribute('aria-labelledby', 'agent-picker-title');
  // This template is static. Pane and host metadata are inserted as text only.
  dialog.innerHTML = `
    <div class="agent-picker-layout">
      <header class="agent-picker-head">
        <h2 id="agent-picker-title">에이전트 선택</h2>
        <form method="dialog"><button type="submit" autofocus>닫기</button></form>
      </header>
      <div class="agent-picker-filters">
        <label class="agent-picker-search">이름 검색<input type="search" autocomplete="off"></label>
        <div><label for="agent-picker-machine">머신</label><select id="agent-picker-machine"></select></div>
        <div><label for="agent-picker-project">프로젝트</label><select id="agent-picker-project"></select></div>
        <div><label for="agent-picker-state">상태</label><select id="agent-picker-state"></select></div>
        <div><label for="agent-picker-sort">정렬</label><select id="agent-picker-sort">
          <option value="attention">주의 필요순</option><option value="recent">머신별 최근 상태 변경순</option>
        </select></div>
      </div>
      <div class="agent-picker-results">
        <p role="status"></p>
        <button class="agent-picker-reset" type="button" hidden>필터 지우기</button>
        <ul></ul>
      </div>
    </div>`;
  document.body.append(dialog);
  trigger.setAttribute('aria-controls', dialog.id);
  trigger.setAttribute('aria-haspopup', 'dialog');

  const search = dialog.querySelector('input')!;
  const select = (filter: string) => dialog.querySelector<HTMLSelectElement>(`#agent-picker-${filter}`)!;
  const machine = select('machine');
  const project = select('project');
  const state = select('state');
  const sort = select('sort');
  const status = dialog.querySelector<HTMLParagraphElement>('[role="status"]')!;
  const reset = dialog.querySelector<HTMLButtonElement>('.agent-picker-reset')!;
  const list = dialog.querySelector('ul')!;
  setOptions(state, '모든 상태', pickerStates.map(value => [value, stateLabels[value]]));
  let rows: AgentPickerRow[] = [];
  let active = '';
  let version = '';
  let buttons = new Map<string, HTMLButtonElement>();
  const previews = options.previews && createPreviewScope(options.previews, 'agent-picker-preview');

  function render() {
    if (!dialog.open) return;
    const machines = new Map(rows.toSorted((a, b) => a.machineOrder - b.machineOrder).map(row => [row.pane.host.id, row.machine]));
    const projects = [...new Set(rows.map(row => row.project))].sort((a, b) => a.localeCompare(b, 'ko'));
    setOptions(machine, '모든 머신', [...machines]);
    setOptions(project, '모든 프로젝트', projects.map(value => [value, value]));
    const filters: AgentPickerFilters = { name: search.value, machine: machine.value, project: project.value,
      state: state.value as AgentPickerFilters['state'], sort: sort.value === 'recent' ? 'recent' : 'attention' };
    const visible = filterAgents(rows, filters);
    const hasFilters = Boolean(filters.name.trim() || filters.machine || filters.project || filters.state);
    const message = visible.length ? `에이전트 ${visible.length}개` : hasFilters ? '검색 조건에 맞는 에이전트가 없습니다.'
      : '표시할 에이전트가 없습니다.';
    if (status.textContent !== message) status.textContent = message;
    reset.hidden = visible.length > 0 || !hasFilters;
    if (reset.hidden && document.activeElement === reset) search.focus({ preventScroll: true });
    // Ignore metadata that doesn't affect the rows, retaining focus across unchanged polling responses.
    const rendered = JSON.stringify([active, visible.map(row => [agentPickerKey(row.pane), row.name, row.machine,
      row.workspace, row.state, row.summary, row.available])]);
    if (version === rendered) return;
    version = rendered;
    const focused = [...buttons].find(([, button]) => button === document.activeElement)?.[0];
    buttons = new Map();
    previews?.clear();
    list.replaceChildren(...visible.map(row => {
      const item = document.createElement('li');
      const key = agentPickerKey(row.pane);
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'agent-picker-row';
      button.disabled = !row.available;
      if (active === key) button.setAttribute('aria-current', 'true');
      const line = span('agent-picker-line');
      const stateName = span('agent-picker-state', stateLabels[row.state]);
      stateName.dataset.state = row.state;
      line.append(span('agent-picker-name', row.name), stateName);
      const place = span('agent-picker-place');
      place.append(span('', row.machine), document.createTextNode(' / '), span('', row.workspace));
      if (!row.available) place.append(document.createTextNode(' (연결할 수 없음)'));
      button.append(line, place, span('agent-picker-summary', row.summary || '작업 요약 없음'));
      // The pane being viewed already has its terminal on screen.
      if (row.available && active !== key) {
        previews?.add(button, { hostId: row.pane.host.id, paneId: row.pane.paneId, terminalId: row.pane.terminalId }, 3);
      }
      button.onclick = () => {
        // Resolve against the latest projection, not the row shown before a refresh.
        const current = rows.find(row => row.available && agentPickerKey(row.pane) === key);
        if (!current) return;
        dialog.close();
        options.choose(current.pane);
      };
      buttons.set(key, button);
      item.append(button);
      return item;
    }));
    if (focused) {
      const button = buttons.get(focused);
      (button && !button.disabled ? button : search).focus({ preventScroll: true });
    }
  }

  function open() {
    if (dialog.open) return;
    options.beforeOpen();
    dialog.showModal();
    render();
    options.refresh();
  }
  trigger.onclick = open;
  dialog.addEventListener('close', () => {
    if (trigger.getClientRects().length && document.activeElement === document.body) trigger.focus();
  });
  window.addEventListener('popstate', () => { if (dialog.open) dialog.close(); });
  search.addEventListener('input', render);
  for (const input of [machine, project, state, sort]) input.addEventListener('change', render);
  reset.onclick = () => {
    search.value = machine.value = project.value = state.value = '';
    search.focus();
    render();
  };
  return {
    open,
    update(panes: readonly PaneInfo[], hosts: readonly HostStatus[] | undefined, selected?: PaneInfo) {
      rows = agentPickerRows(panes, hosts);
      active = selected ? agentPickerKey(selected) : '';
      render();
    },
  };
}

function setOptions(select: HTMLSelectElement, all: string, entries: readonly [string, string][]) {
  const options = [['', all], ...entries];
  if (select.options.length === options.length && options.every(([value, label], index) =>
    select.options[index]?.value === value && select.options[index]?.text === label)) return;
  const current = select.value;
  select.replaceChildren(...options.map(([value, label]) => new Option(label, value)));
  if (options.some(([value]) => value === current)) select.value = current;
}

function span(className: string, text = '') {
  const node = document.createElement('span');
  if (className) node.className = className;
  node.textContent = text;
  return node;
}
