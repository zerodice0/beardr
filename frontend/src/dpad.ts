import { bindDpadGesture, directions, type Direction } from './dpad-gesture.ts';
import { bindKeyGesture } from './key-gesture.ts';

export function bindDpad(panel: HTMLElement, options: {
  enabled: () => boolean;
  press: (direction: Direction) => void | Promise<void>;
}) {
  let trigger: HTMLButtonElement | undefined;
  const keys = (Object.entries(directions) as [Direction, typeof directions[Direction]][]).map(([direction, { glyph, label }]) => {
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.direction = direction;
    button.setAttribute('aria-label', label);
    const face = document.createElement('span');
    face.textContent = glyph;
    face.setAttribute('aria-hidden', 'true');
    button.append(face);
    const cancel = bindKeyGesture(button, () => {
      if (options.enabled() && !panel.hidden) return options.press(direction);
    }, () => options.enabled() && !panel.hidden);
    panel.append(button);
    return { cancel, button };
  });

  function close(restoreFocus = false) {
    if (panel.hidden) return;
    const wasFocused = panel.contains(document.activeElement);
    panel.hidden = true;
    trigger?.setAttribute('aria-expanded', 'false');
    keys.forEach(({ cancel }) => cancel());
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
    close,
    cancel: () => keys.forEach(({ cancel }) => cancel()),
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
        press: options.press,
        toggle(fromKeyboard) {
          if (!panel.hidden) close(true);
          else {
            panel.hidden = false;
            button.setAttribute('aria-expanded', 'true');
            if (fromKeyboard) keys[0].button.focus({ preventScroll: true });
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
