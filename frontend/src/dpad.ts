import { bindDpadGesture, directions, type Direction } from './dpad-gesture.ts';
import { bindKeyGesture } from './key-gesture.ts';
import { directionKey, specialKey, specialKeyLabel, type DpadCorner, type DpadCorners, type SendableEntry } from './keybar-model.ts';
import type { ResolvedKey } from './keys.ts';

const cells: readonly (Direction | DpadCorner | 'enter' | 'mouse')[] = ['nw', 'up', 'ne', 'left', 'enter', 'right', 'sw', 'down', 'mouse'];
const isDirection = (value: string): value is Direction => Object.hasOwn(directions, value);
const mouseIcon = '<svg class="mouse-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="5" y="2" width="14" height="20" rx="7"/><path d="M12 5v5"/></svg>';

type DpadMode = 'closed' | 'directions' | 'mouse';
type DpadAction = 'trigger' | 'select-mouse' | 'dismiss';

export function nextDpadMode(mode: DpadMode, action: DpadAction): DpadMode {
  switch (action) {
    case 'trigger': return mode === 'closed' ? 'directions' : 'closed';
    case 'select-mouse': return mode === 'directions' ? 'mouse' : mode;
    case 'dismiss': return mode === 'directions' ? 'closed' : mode;
  }
}

export function bindDpad(panel: HTMLElement, actions: HTMLElement, options: {
  enabled: () => boolean;
  mouseModeAvailable: boolean;
  resolve: (item: SendableEntry) => ResolvedKey;
  press: (key: ResolvedKey) => void | Promise<void>;
  onMouseModeChange: () => void;
}) {
  let trigger: HTMLButtonElement | undefined;
  let keys: ReturnType<typeof bindKeyGesture>[] = [];
  let mode: DpadMode = 'closed';

  const stage = panel.parentElement!;
  function position() {
    if (panel.hidden || !trigger) return;
    const stageBox = stage.getBoundingClientRect();
    const button = trigger.getBoundingClientRect();
    const centerFromRight = stageBox.right - button.left - button.width / 2;
    const width = panel.offsetWidth;
    panel.style.right = `${Math.max(0, Math.min(stageBox.width - width, centerFromRight - width / 2))}px`;
  }
  const observer = new ResizeObserver(position);
  observer.observe(stage);
  observer.observe(actions);

  function configure(corners: DpadCorners) {
    keys.forEach(cancel => cancel());
    keys = [];
    panel.replaceChildren();
    for (const [index, cell] of cells.entries()) {
      const button = document.createElement('button');
      button.type = 'button';
      button.dataset.cell = cell;
      button.style.gridArea = `${Math.floor(index / 3) + 1} / ${index % 3 + 1}`;
      if (cell === 'mouse') {
        button.setAttribute('aria-label', '마우스 모드 켜기');
        button.innerHTML = mouseIcon;
        button.disabled = !options.mouseModeAvailable;
        if (!button.disabled) keys.push(bindKeyGesture(button, () => {
          if (options.enabled()) transition('select-mouse', true);
        }));
        panel.append(button);
        continue;
      }
      const direction = isDirection(cell);
      const value = direction || cell === 'enter' ? cell : corners[cell];
      if (!value) continue;
      const item = direction ? directionKey(cell) : specialKey(value);
      const name = isDirection(value) ? directions[value].label : specialKeyLabel(value);
      button.classList.toggle('dpad-glyph', isDirection(value) || value === 'backspace');
      button.setAttribute('aria-label', name);
      const resolved = options.resolve(item);
      if (resolved.kind === 'disabled' && options.enabled()) {
        button.setAttribute('aria-disabled', 'true');
        button.title = resolved.reason;
      }
      const face = document.createElement('span');
      face.textContent = item.label;
      face.setAttribute('aria-hidden', 'true');
      button.append(face);
      keys.push(bindKeyGesture(button, () => {
        if (options.enabled() && !panel.hidden) return options.press(options.resolve(item));
      }, () => {
        if (!options.enabled() || panel.hidden) return false;
        const key = options.resolve(item);
        return key.kind !== 'disabled' && key.repeats;
      }));
      panel.append(button);
    }
  }

  function transition(action: DpadAction, keyboard: boolean) {
    const previous = mode;
    mode = nextDpadMode(mode, action);
    if (mode === previous) return;
    if (mode === 'directions') {
      panel.hidden = false;
      position();
      trigger?.setAttribute('aria-expanded', 'true');
      if (keyboard) panel.querySelector<HTMLButtonElement>('[data-cell="up"]')?.focus({ preventScroll: true });
    } else if (previous === 'directions') {
      const wasFocused = panel.contains(document.activeElement);
      panel.hidden = true;
      trigger?.setAttribute('aria-expanded', 'false');
      keys.forEach(cancel => cancel());
      if (wasFocused && keyboard) trigger?.focus({ preventScroll: true });
    }
    if (mode === 'mouse' || previous === 'mouse') options.onMouseModeChange();
  }
  function close(restoreFocus = false) {
    transition('dismiss', restoreFocus);
  }
  function escape(event: KeyboardEvent) {
    if (event.key !== 'Escape' || panel.hidden) return;
    event.preventDefault();
    event.stopPropagation();
    close(true);
  }
  panel.addEventListener('keydown', escape);

  return {
    get open() { return !panel.hidden; },
    get mouseMode() { return mode === 'mouse'; },
    close,
    configure,
    cancel: () => keys.forEach(cancel => cancel()),
    install(button: HTMLButtonElement) {
      trigger = button;
      button.classList.add('dpad-trigger');
      if (mode === 'mouse') {
        button.classList.add('mouse-mode');
        button.innerHTML = mouseIcon;
        button.setAttribute('aria-label', '마우스 모드 끄기');
        button.title = '마우스 모드 끄기';
        return bindKeyGesture(button, () => transition('trigger', true));
      }
      button.setAttribute('aria-controls', panel.id);
      button.setAttribute('aria-expanded', 'false');
      button.addEventListener('keydown', escape);
      const hint = document.createElement('span');
      hint.className = 'dpad-hint';
      hint.hidden = true;
      hint.setAttribute('aria-hidden', 'true');
      button.append(hint);
      return bindDpadGesture(button, {
        enabled: options.enabled,
        press: direction => options.press(options.resolve(directionKey(direction))),
        toggle: fromKeyboard => transition('trigger', fromKeyboard || mode === 'directions'),
        indicate(direction) {
          hint.hidden = !direction;
          hint.textContent = direction ? directions[direction].glyph : '';
          button.classList.toggle('dpad-dragging', Boolean(direction));
        },
      });
    },
  };
}
