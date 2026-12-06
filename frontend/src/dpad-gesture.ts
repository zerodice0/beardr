import { KEY_REPEAT_DELAY, KEY_REPEAT_INTERVAL } from './key-gesture.ts';

export const directions = {
  up: { glyph: '↑', label: '위' }, down: { glyph: '↓', label: '아래' },
  left: { glyph: '←', label: '왼쪽' }, right: { glyph: '→', label: '오른쪽' },
} as const;
export type Direction = keyof typeof directions;

export function joystickDirection(dx: number, dy: number): Direction | undefined {
  if (Math.hypot(dx, dy) <= 16) return undefined;
  if (Math.abs(dx) >= Math.abs(dy)) return dx < 0 ? 'left' : 'right';
  return dy < 0 ? 'up' : 'down';
}

type Schedule = (callback: () => void, delay: number) => () => void;
const scheduleTimeout: Schedule = (callback, delay) => {
  const id = setTimeout(callback, delay);
  return () => clearTimeout(id);
};

export function createJoystick(press: (direction: Direction) => void | Promise<void>,
  indicate: (direction?: Direction) => void, schedule: Schedule = scheduleTimeout) {
  let active: { direction: Direction } | undefined;
  let cancelTimer: (() => void) | undefined;

  function setDirection(direction?: Direction) {
    if (direction === active?.direction) return;
    cancelTimer?.();
    cancelTimer = undefined;
    const current = direction && { direction };
    active = current;
    indicate(direction);
    if (!current) return;

    const initial = press(current.direction);
    const repeat = async () => {
      if (active !== current) return;
      await press(current.direction);
      if (active === current) cancelTimer = schedule(repeat, KEY_REPEAT_INTERVAL);
    };
    cancelTimer = schedule(async () => {
      // The transport queues real direction changes immediately, but repeats
      // wait for delivery so a stalled connection cannot accumulate them.
      await initial;
      await repeat();
    }, KEY_REPEAT_DELAY);
  }

  return {
    move(dx: number, dy: number) {
      const direction = joystickDirection(dx, dy);
      setDirection(direction);
      return direction;
    },
    stop: () => setDirection(undefined),
  };
}

export function bindDpadGesture(button: HTMLButtonElement, handlers: {
  enabled: () => boolean;
  toggle: (fromKeyboard: boolean) => void;
  press: (direction: Direction) => void | Promise<void>;
  indicate: (direction?: Direction) => void;
}): () => void {
  const joystick = createJoystick(handlers.press, handlers.indicate);
  let pointer: { id: number; x: number; y: number; dragged: boolean } | undefined;
  function cancel() {
    pointer = undefined;
    joystick.stop();
  }
  button.addEventListener('pointerdown', event => {
    if (!event.isPrimary || event.button !== 0) return;
    event.preventDefault(); // Never move focus to or away from the terminal editor.
    if (!handlers.enabled()) return;
    cancel();
    pointer = { id: event.pointerId, x: event.clientX, y: event.clientY, dragged: false };
    button.setPointerCapture(event.pointerId);
  });
  function move(event: PointerEvent) {
    if (!pointer || pointer.id !== event.pointerId) return;
    if (joystick.move(event.clientX - pointer.x, event.clientY - pointer.y)) pointer.dragged = true;
  }
  button.addEventListener('pointermove', move);
  button.addEventListener('pointerup', event => {
    if (pointer?.id !== event.pointerId) return;
    move(event);
    const dragged = pointer.dragged;
    cancel();
    if (!dragged && handlers.enabled()) handlers.toggle(false);
  });
  for (const type of ['pointercancel', 'lostpointercapture'] as const) {
    button.addEventListener(type, event => { if (event.pointerId === pointer?.id) cancel(); });
  }
  button.addEventListener('touchend', event => event.preventDefault(), { passive: false });
  button.addEventListener('contextmenu', event => event.preventDefault());
  button.addEventListener('click', event => {
    if (event.detail === 0 && handlers.enabled()) handlers.toggle(true);
  });
  return cancel;
}
