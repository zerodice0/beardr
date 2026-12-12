import { cornerLabels, defaultDpadCorners, defaultEntries, dpadEntry, herdrEntry, isCornerValue, piDefaults, profileNames,
  specialKeyLabel, specialKeys, type DpadCorner, type DpadCorners, type KeyEntry, type Profile } from './keybar-model.ts';
import { chordCaption, chordName, parseChord, resolveChord, type Latch } from './keys.ts';

function appendSpecialKeys(select: HTMLSelectElement, allowDpad: boolean) {
  for (const [name, keys] of specialKeys) {
    const group = document.createElement('optgroup');
    group.label = name;
    for (const key of keys) {
      if (allowDpad || key !== 'dpad') group.append(new Option(specialKeyLabel(key), key));
    }
    select.append(group);
  }
}

export function byId<T extends HTMLElement>(id: string): T {
  const element = document.getElementById(id);
  if (!element) throw new Error(`Missing #${id}`);
  return element as T;
}

interface EditorOptions {
  supportsHerdr: boolean;
  profile: Profile;
  trigger: HTMLButtonElement;
  items: KeyEntry[];
  corners: DpadCorners;
  bindingPath: string;
  save(items: KeyEntry[] | undefined, corners?: DpadCorners): boolean;
  refresh?(path: string): Promise<string>;
}

function newKeyId(): string {
  // getRandomValues is also available on ordinary HTTP origins.
  const random = globalThis.crypto;
  return `custom-${random.randomUUID?.() ?? Array.from(random.getRandomValues(new Uint8Array(16)),
    byte => byte.toString(16).padStart(2, '0')).join('')}`;
}

export function createEditor() {
  const dialog = byId<HTMLDialogElement>('key-editor');
  const list = byId<HTMLOListElement>('editor-items');
  const title = byId('editor-title');
  const saving = byId('editor-saving');
  const form = byId<HTMLFormElement>('add-key');
  const kind = byId<HTMLSelectElement>('key-kind');
  const value = byId<HTMLInputElement>('key-value');
  const latch = byId<HTMLSelectElement>('latch-value');
  const chordFields = byId<HTMLFieldSetElement>('chord-fields');
  const special = byId<HTMLSelectElement>('special-key');
  const character = byId<HTMLInputElement>('key-character');
  const modifierButtons = [...chordFields.querySelectorAll<HTMLButtonElement>('button[data-modifier]')];
  const previewBox = byId('chord-preview-box');
  const preview = byId<HTMLOutputElement>('chord-preview');
  const previewName = preview.querySelector('span')!;
  const previewCaption = preview.querySelector('small')!;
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
  appendSpecialKeys(special, true);
  const cornerFields = byId('dpad-corner-fields');
  const cornerInputs = (Object.entries(cornerLabels) as [DpadCorner, string][]).map(([position, name]) => {
    const label = document.createElement('label');
    label.textContent = name;
    const select = document.createElement('select');
    select.append(new Option('비움', ''));
    appendSpecialKeys(select, false);
    select.addEventListener('change', () => {
      if (!isCornerValue(select.value)) return;
      options.corners = { ...options.corners, [position]: select.value };
      reportSave(options.save(undefined, options.corners));
    });
    label.append(select);
    cornerFields.append(label);
    return { position, select };
  });

  function renderCorners() {
    for (const { position, select } of cornerInputs) select.value = options.corners[position];
  }

  function save(corners?: DpadCorners) {
    reportSave(options.save(items.map(item => ({ ...item })), corners));
  }

  function reportSave(stored: boolean) {
    saving.textContent = stored ? '변경 사항을 이 브라우저에 저장했습니다.' : '브라우저에 저장할 수 없습니다. 이 페이지에서만 변경 사항을 유지합니다.';
  }

  function render(focusRow = -1, focusAction = 'name') {
    list.replaceChildren();
    // Keep the stored order intact when editing against an older gateway.
    const movable = items.flatMap((item, index) =>
      item.type === 'dpad' || (item.type === 'herdr' && !options.supportsHerdr) ? [] : [index]);
    const fixed = items.findIndex(item => item.type === 'dpad');
    const order = fixed < 0 ? movable : [...movable, fixed];
    byId('editor-empty').hidden = order.length > 0;
    for (const [position, index] of order.entries()) {
      const item = items[index];
      const cell = document.createElement('li');
      const row = document.createElement('div');
      row.className = 'editor-row';
      const detail = document.createElement('code');
      detail.textContent = item.type === 'dpad' ? '십자키 · 첨부 버튼 왼쪽에 고정' : item.type === 'herdr' ? 'herdr 명령' : item.value;
      const itemSummary = document.createElement('div');
      itemSummary.className = 'editor-item';
      const name = document.createElement('input');
      name.value = item.label;
      name.maxLength = 40;
      name.dataset.action = 'name';
      name.setAttribute('aria-label', item.type === 'dpad' ? '십자키 버튼 이름' : `${position + 1}번째 버튼 이름`);
      name.addEventListener('change', () => {
        const trimmed = name.value.trim();
        if (trimmed) {
          item.label = trimmed;
          save();
          for (const button of buttons.querySelectorAll('button')) {
            button.setAttribute('aria-label', `${item.label} ${button.title}`);
          }
        }
        name.value = item.label;
      });
      itemSummary.append(name, detail);
      const buttons = document.createElement('div');
      buttons.className = 'editor-actions';
      for (const [action, text, glyph, delta] of [
        ['up', '위로', '↑', -1], ['down', '아래로', '↓', 1], ['remove', '삭제', '삭제', 0],
      ] as const) {
        if (item.type === 'dpad' && delta !== 0) continue;
        const to = movable[position + delta];
        const button = document.createElement('button');
        button.type = 'button';
        button.textContent = glyph;
        button.title = text;
        button.setAttribute('aria-label', `${item.label} ${text}`);
        button.dataset.action = action;
        button.disabled = delta !== 0 && to === undefined;
        button.addEventListener('click', () => {
          if (delta === 0) items.splice(index, 1);
          else [items[index], items[to]] = [items[to], items[index]];
          save();
          render(Math.min(position + delta, order.length - (delta === 0 ? 2 : 1)), delta === 0 ? 'name' : action);
          if (!list.children.length) kind.focus();
        });
        buttons.append(button);
      }
      row.append(itemSummary, buttons);
      cell.append(row);
      list.append(cell);
      if (focusRow === position) (row.querySelector<HTMLElement>(`[data-action=${focusAction}]:not(:disabled)`) ?? name).focus();
    }
  }

  function clearError() {
    error.hidden = true;
    error.textContent = '';
    for (const field of [value, character, special]) field.removeAttribute('aria-invalid');
  }

  function selectedChord() {
    const text = character.value;
    // The selection, rather than a mobile keyboard's automatic casing, sets Shift.
    if (text && [...text].length !== 1) return null;
    const base = special.value || (text === ' ' ? 'space' : /^[A-Z]$/.test(text) ? text.toLowerCase() : text);
    const pressed = modifierButtons.filter(button => button.getAttribute('aria-pressed') === 'true');
    return base ? parseChord([...pressed.map(button => button.dataset.modifier!), base].join('+')) : null;
  }

  function updatePreview() {
    const isDpad = special.value === 'dpad';
    for (const button of modifierButtons) button.disabled = isDpad;
    const chord = isDpad ? null : selectedChord();
    const resolved = chord && resolveChord(chord);
    const caption = isDpad ? dpadEntry.label : chord ? chordCaption(chord) : '';
    const name = label.value.trim() || caption;
    previewName.textContent = caption ? name : '키를 선택하세요';
    previewCaption.textContent = resolved?.kind === 'disabled' ? '보낼 수 없음' : caption;
    previewCaption.hidden = !caption || (name === caption && resolved?.kind !== 'disabled');
    preview.classList.toggle('unavailable', resolved?.kind === 'disabled');
  }

  function updateKind() {
    const isKey = kind.value === 'key';
    const isAction = kind.value === 'action';
    chordFields.hidden = chordFields.disabled = previewBox.hidden = !isKey;
    byId('action-field').hidden = value.disabled = !isAction;
    byId('latch-field').hidden = latch.disabled = kind.value !== 'latch';
    clearError();
    updatePreview();
  }

  function badValue(field: HTMLInputElement | HTMLSelectElement, message: string) {
    error.textContent = message;
    error.hidden = false;
    field.setAttribute('aria-invalid', 'true');
    field.focus();
  }

  function resetChord() {
    character.value = special.value = '';
    for (const button of modifierButtons) button.setAttribute('aria-pressed', 'false');
    updatePreview();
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
        badValue(value, 'app.thinking.cycle과 같은 pi 동작 이름을 입력하세요.');
        return;
      }
      item = { id, type: 'action', value: action, label: name || action };
    } else if (kind.value === 'herdr') {
      item = { ...herdrEntry, id, label: name || herdrEntry.label };
    } else if (special.value === 'dpad') {
      if (items.some(existing => existing.type === 'dpad')) {
        badValue(special, '십자키는 키 바에 하나만 추가할 수 있습니다.');
        return;
      }
      item = { ...dpadEntry, id, label: name || dpadEntry.label };
    } else {
      const chord = selectedChord();
      if (!chord) {
        badValue(character.value ? character : special,
          '특수키를 고르거나 글자·숫자·기호 한 개를 입력하세요. 수식키는 Ctrl, Alt, Shift, Super/Cmd 중에서 고르세요.');
        return;
      }
      item = { id, type: 'key', value: chordName(chord), label: name || chordCaption(chord) };
    }
    items.push(item);
    save();
    render();
    value.value = label.value = '';
    resetChord();
    (kind.value === 'key' ? special : kind.value === 'action' ? value : kind.value === 'latch' ? latch : kind).focus();
  });
  reset.addEventListener('click', () => {
    items = defaultEntries(options.profile);
    options.corners = { ...defaultDpadCorners };
    save(options.corners);
    render();
    renderCorners();
  });
  kind.addEventListener('change', updateKind);
  value.addEventListener('input', clearError);
  label.addEventListener('input', updatePreview);
  special.addEventListener('change', () => {
    if (special.value) character.value = '';
    clearError();
    updatePreview();
  });
  character.addEventListener('input', () => {
    if (character.value) special.value = '';
    clearError();
    updatePreview();
  });
  for (const button of modifierButtons) button.addEventListener('click', () => {
    button.setAttribute('aria-pressed', String(button.getAttribute('aria-pressed') !== 'true'));
    updatePreview();
  });
  bindingForm.addEventListener('submit', async event => {
    event.preventDefault();
    const active = options;
    const status = await active.refresh?.(path.value.trim());
    if (dialog.open && options === active && status !== undefined) saving.textContent = status;
  });
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => { if (!dialog.open) options.trigger.focus(); });

  return (next: EditorOptions) => {
    options = next;
    items = next.items.map(item => ({ ...item }));
    title.textContent = `${profileNames[options.profile]} 키 바 편집`;
    saving.textContent = '변경 사항은 이 브라우저에 저장됩니다.';
    const menu = kind.querySelector<HTMLOptionElement>('option[value=herdr]')!;
    menu.hidden = menu.disabled = !options.supportsHerdr;
    kind.options[2].hidden = kind.options[2].disabled = options.profile !== 'pi';
    byId('binding-settings').hidden = options.profile !== 'pi' || !options.refresh;
    path.value = options.bindingPath;
    form.reset();
    resetChord();
    updateKind();
    render();
    renderCorners();
    dialog.showModal();
    dialog.scrollTop = 0;
  };
}
