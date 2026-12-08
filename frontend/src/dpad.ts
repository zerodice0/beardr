import { bindDpadGesture, directions, type Direction } from './dpad-gesture.ts';
import { bindKeyGesture } from './key-gesture.ts';
import { directionKey, specialKey, specialKeyLabel, type DpadCorner, type DpadCorners, type SendableEntry } from './keybar-model.ts';
import type { ResolvedKey } from './keys.ts';

const cells: readonly (Direction | DpadCorner | 'enter')[] = ['nw', 'up', 'ne', 'left', 'enter', 'right', 'sw', 'down', 'se'];
const isDirection = (value: string): value is Direction => Object.hasOwn(directions, value);

export function bindDpad(panel: HTMLElement, actions: HTMLElement, options: {
  enabled: () => boolean;
  resolve: (item: SendableEntry) => ResolvedKey;
  press: (key: ResolvedKey) => void | Promise<void>;
}) {
  let trigger: HTMLButtonElement | undefined;
  let keys: ReturnType<typeof bindKeyGesture>[] = [];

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
      const direction = isDirection(cell);
      const value = direction || cell === 'enter' ? cell : corners[cell];
      if (!value) continue;
      const item = direction ? directionKey(cell) : specialKey(value);
      const name = isDirection(value) ? directions[value].label : specialKeyLabel(value);
      const button = document.createElement('button');
      button.type = 'button';
      button.classList.toggle('dpad-glyph', isDirection(value) || value === 'backspace');
      button.dataset.cell = cell;
      button.style.gridArea = `${Math.floor(index / 3) + 1} / ${index % 3 + 1}`;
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

  function close(restoreFocus = false) {
    if (panel.hidden) return;
    const wasFocused = panel.contains(document.activeElement);
    panel.hidden = true;
    trigger?.setAttribute('aria-expanded', 'false');
    keys.forEach(cancel => cancel());
    if (wasFocused && restoreFocus) trigger?.focus({ preventScroll: true });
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
    close,
    configure,
    cancel: () => keys.forEach(cancel => cancel()),
    install(button: HTMLButtonElement) {
      trigger = button;
      button.classList.add('dpad-trigger');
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
        toggle(fromKeyboard) {
          if (!panel.hidden) close(true);
          else {
            panel.hidden = false;
            position();
            button.setAttribute('aria-expanded', 'true');
            if (fromKeyboard) panel.querySelector<HTMLButtonElement>('[data-cell="up"]')?.focus({ preventScroll: true });
          }
        },
        indicate(direction) {
          hint.hidden = !direction;
          hint.textContent = direction ? directions[direction].glyph : '';
          button.classList.toggle('dpad-dragging', Boolean(direction));
        },
      });
    },
  };
}
