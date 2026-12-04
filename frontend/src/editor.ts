import { defaultEntries, piDefaults, profileNames, type KeyEntry, type Profile } from './keybar-model.ts';
import { chordCaption, parseChord, type Latch } from './keys.ts';

export function byId<T extends HTMLElement>(id: string): T {
  const element = document.getElementById(id);
  if (!element) throw new Error(`Missing #${id}`);
  return element as T;
}

interface EditorOptions {
  profile: Profile;
  items: KeyEntry[];
  bindingPath: string;
  save(items: KeyEntry[]): boolean;
  refresh(path: string): Promise<string>;
}

function newKeyId(): string {
  // getRandomValues is also available on ordinary HTTP origins.
  const random = globalThis.crypto;
  return `custom-${random.randomUUID?.() ?? Array.from(random.getRandomValues(new Uint8Array(16)),
    byte => byte.toString(16).padStart(2, '0')).join('')}`;
}

export function createEditor(trigger: HTMLButtonElement) {
  const dialog = byId<HTMLDialogElement>('key-editor');
  const list = byId<HTMLOListElement>('editor-items');
  const title = byId('editor-title');
  const saving = byId('editor-saving');
  const form = byId<HTMLFormElement>('add-key');
  const kind = byId<HTMLSelectElement>('key-kind');
  const value = byId<HTMLInputElement>('key-value');
  const latch = byId<HTMLSelectElement>('latch-value');
  const help = byId('key-help');
  const valueLabel = byId('key-value-label');
  const error = byId('key-error');
  const label = byId<HTMLInputElement>('key-label');
  const reset = byId<HTMLButtonElement>('reset-keys');
  const path = byId<HTMLInputElement>('binding-path');
  const bindingForm = byId<HTMLFormElement>('binding-form');
  const close = byId<HTMLButtonElement>('close-editor');
  let options: EditorOptions;
  let items: KeyEntry[];

  const actions = byId<HTMLDataListElement>('pi-actions');
  for (const name of piDefaults.keys()) actions.append(new Option(name, name));

  function save() {
    const stored = options.save(items.map(item => ({ ...item })));
    saving.textContent = stored ? '변경 사항을 이 브라우저에 저장했습니다.' : '브라우저에 저장할 수 없습니다. 이 페이지에서만 변경 사항을 유지합니다.';
  }

  function render(focusRow = -1, focusAction = 'name') {
    list.replaceChildren();
    for (const [index, item] of items.entries()) {
      const cell = document.createElement('li');
      const row = document.createElement('div');
      row.className = 'editor-row';
      const detail = document.createElement('code');
      detail.textContent = item.value;
      const nameLabel = document.createElement('label');
      nameLabel.textContent = '버튼 이름';
      const name = document.createElement('input');
      name.value = item.label;
      name.maxLength = 40;
      name.dataset.action = 'name';
      name.setAttribute('aria-label', `${index + 1}번째 버튼 이름`);
      name.addEventListener('change', () => {
        const trimmed = name.value.trim();
        if (trimmed) {
          item.label = trimmed;
          save();
          for (const button of buttons.querySelectorAll('button')) {
            button.setAttribute('aria-label', `${item.label} ${button.textContent}`);
          }
        }
        name.value = item.label;
      });
      nameLabel.append(name);
      const buttons = document.createElement('div');
      buttons.className = 'editor-actions';
      for (const [action, text, delta] of [['up', '위로', -1], ['down', '아래로', 1], ['remove', '삭제', 0]] as const) {
        const button = document.createElement('button');
        button.type = 'button';
        button.textContent = text;
        button.setAttribute('aria-label', `${item.label} ${text}`);
        button.dataset.action = action;
        button.disabled = delta !== 0 && !items[index + delta];
        button.addEventListener('click', () => {
          items.splice(index, 1);
          if (delta !== 0) items.splice(index + delta, 0, item);
          save();
          render(Math.min(index + delta, items.length - 1), delta === 0 ? 'name' : action);
          if (!items.length) kind.focus();
        });
        buttons.append(button);
      }
      row.append(detail, nameLabel, buttons);
      cell.append(row);
      list.append(cell);
      if (focusRow === index) (row.querySelector<HTMLElement>(`[data-action=${focusAction}]:not(:disabled)`) ?? name).focus();
    }
  }

  function clearError() {
    error.hidden = true;
    error.textContent = '';
    value.removeAttribute('aria-invalid');
  }

  function updateKind() {
    const isLatch = kind.value === 'latch';
    const isAction = kind.value === 'action';
    value.hidden = valueLabel.hidden = value.disabled = isLatch;
    latch.hidden = latch.disabled = !isLatch;
    valueLabel.textContent = isAction ? 'pi 동작 이름' : '키 또는 조합';
    if (isAction) value.setAttribute('list', actions.id);
    else value.removeAttribute('list');
    help.textContent = isLatch ? '탭해서 수식키를 고정하거나 풉니다.' : isAction
      ? '예: app.thinking.cycle' : '예: Esc, Ctrl+W, Ctrl++, PageUp';
    clearError();
  }

  function badValue(message: string) {
    error.textContent = message;
    error.hidden = false;
    value.setAttribute('aria-invalid', 'true');
    value.focus();
  }

  form.addEventListener('submit', event => {
    event.preventDefault();
    clearError();
    const id = newKeyId();
    let item: KeyEntry;
    const name = label.value.trim();
    if (kind.value === 'latch') {
      item = { id, type: 'latch', value: latch.value as Latch, label: name || latch.selectedOptions[0].text };
    } else if (kind.value === 'action') {
      const action = value.value.trim();
      if (options.profile !== 'pi' || !/^[\w.-]+$/.test(action)) {
        badValue('app.thinking.cycle과 같은 pi 동작 이름을 입력하세요.');
        return;
      }
      item = { id, type: 'action', value: action, label: name || action };
    } else {
      const chord = parseChord(value.value);
      if (!chord) {
        badValue('Esc 또는 Ctrl+W처럼 키나 조합을 입력하세요.');
        return;
      }
      item = { id, type: 'key', value: value.value === ' ' ? 'space' : value.value.trim(), label: name || chordCaption(chord) };
    }
    items.push(item);
    save();
    render();
    value.value = label.value = '';
    (value.disabled ? latch : value).focus();
  });
  reset.addEventListener('click', () => {
    items = defaultEntries(options.profile);
    save();
    render();
  });
  kind.addEventListener('change', updateKind);
  value.addEventListener('input', clearError);
  bindingForm.addEventListener('submit', async event => {
    event.preventDefault();
    const active = options;
    const status = await active.refresh(path.value.trim());
    if (dialog.open && options === active) saving.textContent = status;
  });
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => trigger.focus());

  return (next: EditorOptions) => {
    options = next;
    items = next.items.map(item => ({ ...item }));
    title.textContent = `${profileNames[options.profile]} 키 바 편집`;
    saving.textContent = '변경 사항은 이 브라우저에 저장됩니다.';
    kind.options[2].hidden = kind.options[2].disabled = options.profile !== 'pi';
    byId('binding-settings').hidden = options.profile !== 'pi';
    path.value = options.bindingPath;
    form.reset();
    updateKind();
    render();
    dialog.showModal();
  };
}
