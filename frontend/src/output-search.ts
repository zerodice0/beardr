import type { OutputMatch, OutputSearchResult, Transport } from './transport.ts';

export const MAX_QUERY = 200;

/** A short reason the query cannot be sent, or undefined when it can. */
export function queryProblem(query: string): string | undefined {
  const text = query.trim();
  if (!text) return '검색어를 입력하세요.';
  if ([...text].length > MAX_QUERY) return `검색어는 ${MAX_QUERY}자까지 입력할 수 있습니다.`;
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f-\u009f]/u.test(text)) return '검색어에 제어 문자를 넣을 수 없습니다.';
}

export function distanceLabel(match: OutputMatch): string {
  const rows = match.fromBottom ?? 0;
  return rows === 0 ? '맨 아래 줄' : `맨 아래에서 ${rows}줄 위`;
}

export function summary(result: OutputSearchResult): string {
  if (!result.total) {
    return result.complete ? '일치하는 줄이 없습니다.'
      : `최근 ${result.searchedRows}줄에서 일치하는 줄이 없습니다. 더 오래된 출력은 검색하지 못했습니다.`;
  }
  const shown = result.matches.length;
  const count = shown < result.total ? `${result.total}건 중 최근 ${shown}건` : `${result.total}건`;
  return result.complete ? `${count} 찾았습니다.`
    : `최근 ${result.searchedRows}줄에서 ${count} 찾았습니다. 그보다 오래된 출력은 검색하지 못했습니다.`;
}

/** What to tell the user after the viewport moved to a result and the visible rows were read again. */
export function jumpOutcome(visible: OutputSearchResult | undefined, text: string):
  { found: true; row: number; message: string } | { found: false; message: string } {
  const hit = visible?.matches.find(match => match.text === text);
  if (hit) return { found: true, row: hit.row, message: `검색 결과로 이동했습니다. 화면 위에서 ${hit.row + 1}번째 줄입니다.` };
  return { found: false, message: '이동했지만 그 줄을 화면에서 찾지 못했습니다. 출력이 늘어 위치가 밀렸을 수 있으니 다시 검색하세요.' };
}

export const viewOnlyNote = '입력권이 없어 화면을 움직일 수 없습니다. 찾은 줄만 확인할 수 있습니다.';

export interface OutputSearchOptions {
  dialog: HTMLDialogElement;
  form: HTMLFormElement;
  input: HTMLInputElement;
  status: HTMLElement;
  list: HTMLElement;
  open: HTMLButtonElement;
  close: HTMLButtonElement;
  /** The transport's search, or undefined when the gateway cannot search. */
  search: () => Transport['searchOutput'];
  target: () => { hostId: string; terminalId: string } | undefined;
  /** Moves the shared viewport; defined only while this client holds the input right. */
  jump: () => ((offsetFromBottom: number) => Promise<number | undefined>) | undefined;
  notice: (text: string) => void;
  errorMessage: (error: unknown) => string;
  /** Called after a successful jump so the host can refresh its scroll position. */
  moved: () => void;
}

export function bindOutputSearch(options: OutputSearchOptions) {
  let controller: AbortController | undefined;
  let generation = 0;
  let resultSummary = '';
  const { dialog, input, status, list } = options;

  function clear() {
    controller?.abort();
    controller = undefined;
    generation++;
    list.replaceChildren();
    status.textContent = '';
  }

  function updatePermission() {
    const first = list.querySelector<HTMLButtonElement>('.search-hit');
    if (!first) return;
    const disabled = !options.jump();
    if (first.disabled === disabled) return;
    if (disabled && list.contains(document.activeElement)) input.focus({ preventScroll: true });
    for (const button of list.querySelectorAll<HTMLButtonElement>('.search-hit')) button.disabled = disabled;
    status.textContent = disabled ? `${resultSummary} ${viewOnlyNote}` : resultSummary;
  }

  function refresh() {
    options.open.hidden = !options.search() || !options.target();
    updatePermission();
    if (options.open.hidden && dialog.open) dialog.close();
  }

  async function jumpTo(match: OutputMatch, token: number) {
    const move = options.jump();
    const search = options.search();
    const target = options.target();
    if (!move || !search || !target || match.offsetFromBottom === undefined) return;
    dialog.close();
    try {
      await move(match.offsetFromBottom);
      options.moved();
      const visible = await search({ ...target, query: input.value.trim(), source: 'viewport' }).catch(() => undefined);
      if (token !== generation) return;
      options.notice(jumpOutcome(visible, match.text).message);
    } catch (error) {
      options.notice(`검색 결과로 이동하지 못했습니다. ${options.errorMessage(error)}`);
    }
  }

  function render(result: OutputSearchResult, token: number) {
    resultSummary = summary(result);
    status.textContent = resultSummary;
    list.replaceChildren(...result.matches.map(match => {
      const item = document.createElement('li');
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'search-hit';
      const where = document.createElement('span');
      where.className = 'search-where';
      where.textContent = distanceLabel(match);
      const text = document.createElement('span');
      text.className = 'search-text';
      text.textContent = match.text || '(빈 줄)';
      button.append(where, text);
      button.addEventListener('click', () => { void jumpTo(match, token); });
      item.append(button);
      return item;
    }));
    updatePermission();
  }

  options.form.addEventListener('submit', event => {
    event.preventDefault();
    const search = options.search();
    const target = options.target();
    const problem = queryProblem(input.value);
    if (problem || !search || !target) {
      status.textContent = problem ?? '이 pane에서는 검색할 수 없습니다.';
      list.replaceChildren();
      return;
    }
    controller?.abort();
    const mine = controller = new AbortController();
    const token = ++generation;
    list.replaceChildren();
    status.textContent = '검색 중…';
    search({ ...target, query: input.value.trim() }, mine.signal).then(result => {
      if (token === generation) render(result, token);
    }, error => {
      if (token === generation) status.textContent = options.errorMessage(error);
    });
  });
  options.open.addEventListener('click', () => {
    if (!options.target()) return;
    if (!dialog.open) dialog.showModal();
    input.focus();
    input.select();
  });
  options.close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => { controller?.abort(); });
  return { refresh, clear };
}
