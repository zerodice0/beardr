import type { TerminalScroll, TerminalWheel } from './transport.ts';

const LOCK_DISTANCE = 8;
const MAX_STEPS = 32;
const STOP_SPEED = 0.08;
const COAST_TIME = 135;
// The default herdr capture scroll is three lines per wheel report. Herdr owns
// the actual step size, and sends only one mouse report per step to apps.
const LINES_PER_WHEEL = 3;

type Point = { clientX: number; clientY: number };
export type TerminalGrid = { rect: Pick<DOMRect, 'left' | 'top' | 'width' | 'height'>; cols: number; rows: number };
type Finger = { id: number; point: Point; axis?: 'x' | 'y'; time: number; speed: number; pixels: number };

export function terminalGridCell(point: Point, { rect, cols, rows }: TerminalGrid) {
  if (rect.width <= 0 || rect.height <= 0 || cols <= 0 || rows <= 0) return;
  const cell = (value: number, span: number, count: number) =>
    Math.min(count - 1, Math.max(0, Math.floor(value / span * count)));
  return {
    column: cell(point.clientX - rect.left, rect.width, cols),
    row: cell(point.clientY - rect.top, rect.height, rows),
  };
}

export function scrollAxis(dx: number, dy: number) {
  if (Math.hypot(dx, dy) < LOCK_DISTANCE) return undefined;
  return Math.abs(dy) > Math.abs(dx) ? 'y' : 'x';
}

export function scrollSteps(total: number, stepSize: number) {
  const steps = Math.trunc(total / stepSize);
  return { steps, rest: total - steps * stepSize };
}

export function coast(speed: number, elapsed: number) {
  const rest = speed * Math.exp(-elapsed / COAST_TIME);
  return { pixels: (speed - rest) * COAST_TIME, speed: rest };
}

function claim(event: Event) {
  if (event.cancelable) event.preventDefault();
  event.stopImmediatePropagation();
}

export function bindTerminalScroll(element: HTMLElement, button: HTMLButtonElement, options: {
  grid: () => TerminalGrid; active: () => boolean; pinching: () => boolean;
  send: (request: TerminalScroll) => Promise<number | undefined>;
  reportError: (error: unknown) => void; focusInput: () => void; signal: AbortSignal;
}) {
  let finger: Finger | undefined;
  let inertia = 0;
  let wheelPixels = 0;
  let pending: TerminalWheel | undefined;
  let sending = false;
  let reading = false;
  let timer = 0;
  let statusVersion = 0;
  let atBottom = false;
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const active = () => !options.signal.aborted && options.active();
  const readPosition = () => {
    if (!active() || timer || reading) return;
    // An attach PTY write is not a herdr scroll receipt. Let herdr render, then
    // read the real offset; also refresh on output if that render arrives late.
    timer = window.setTimeout(() => {
      timer = 0;
      if (!active() || sending) return;
      const version = statusVersion;
      reading = true;
      void options.send({ action: 'position' }).then(offset => {
        if (active() && statusVersion === version && !sending) {
          atBottom = offset === 0;
          button.hidden = !offset;
        }
      }, () => {}).finally(() => {
        reading = false;
        if (statusVersion !== version) readPosition();
      });
    }, 110);
  };
  const flush = () => {
    if (!active() || sending || !pending) return;
    const wheel = pending;
    pending = undefined;
    if (!wheel.steps) return;
    sending = true;
    atBottom = false;
    void options.send({ action: 'wheel', ...wheel }).catch(error => {
      if (active()) options.reportError(error);
      stopMotion();
    }).finally(() => {
      sending = false;
      statusVersion++;
      flush();
      readPosition();
    });
  };
  function wheel(steps: number, point: Point, grid: TerminalGrid, modifiers = 0) {
    if (!active() || !steps) return;
    const cell = terminalGridCell(point, grid);
    if (!cell) return;
    const batched = pending?.modifiers === modifiers ? pending.steps : 0;
    pending = { steps: Math.max(-MAX_STEPS, Math.min(MAX_STEPS, batched + steps)), ...cell, modifiers };
    flush();
  }
  function stopInertia() {
    if (inertia) cancelAnimationFrame(inertia);
    inertia = 0;
  }
  function stopMotion() {
    if (finger) finger.speed = finger.pixels = 0;
    stopInertia();
    pending = undefined;
    wheelPixels = 0;
  }
  function touchDelta(stroke: Finger, pixels: number) {
    const grid = options.grid();
    const height = grid.rect.height / grid.rows;
    if (!height) return;
    const { steps, rest } = scrollSteps(stroke.pixels + pixels, LINES_PER_WHEEL * height);
    stroke.pixels = rest;
    wheel(steps, stroke.point, grid);
  }
  function startCoast(stroke: Finger, time: number) {
    if (reduceMotion.matches || time - stroke.time > 85 || Math.abs(stroke.speed) < STOP_SPEED) return;
    let lastFrame = performance.now();
    const frame = (now: number) => {
      inertia = 0;
      if (!active() || now - lastFrame > 100) return;
      const { pixels, speed } = coast(stroke.speed, now - lastFrame);
      stroke.speed = speed;
      lastFrame = now;
      touchDelta(stroke, pixels);
      if (Math.abs(speed) >= STOP_SPEED) inertia = requestAnimationFrame(frame);
    };
    inertia = requestAnimationFrame(frame);
  }
  const listeners = { capture: true, passive: false, signal: options.signal };
  // Register after the pinch handler. It claims multi-touch first; its first
  // claimed event also cancels this recognizer via the pinching callback below.
  element.addEventListener('touchstart', event => {
    stopMotion();
    const touch = event.touches[0];
    if (event.touches.length !== 1 || !touch || options.pinching()) { finger = undefined; return; }
    finger = { id: touch.identifier, point: touch, time: event.timeStamp, speed: 0, pixels: 0 };
  }, listeners);
  element.addEventListener('touchmove', event => {
    const stroke = finger;
    const touch = event.touches[0];
    if (!stroke || event.touches.length !== 1 || touch.identifier !== stroke.id || options.pinching()) return;
    // Follow the finger like page scrolling: dragging down reveals older output,
    // dragging up returns toward live output.
    const dy = touch.clientY - stroke.point.clientY;
    stroke.axis ??= scrollAxis(touch.clientX - stroke.point.clientX, dy);
    if (!stroke.axis) return;
    claim(event); // A drag must never synthesize a click or focus the input.
    const elapsed = Math.max(1, event.timeStamp - stroke.time);
    stroke.point = touch;
    stroke.time = event.timeStamp;
    if (stroke.axis === 'y') {
      stroke.speed = Math.max(-2.2, Math.min(2.2, dy / elapsed));
      touchDelta(stroke, dy);
    }
  }, listeners);
  const end = (event: TouchEvent) => {
    const stroke = finger;
    finger = undefined;
    if (!stroke?.axis) return;
    claim(event);
    if (event.type === 'touchend' && !event.touches.length && stroke.axis === 'y' && active()) {
      startCoast(stroke, event.timeStamp);
    } else stopMotion();
  };
  element.addEventListener('touchend', end, listeners);
  element.addEventListener('touchcancel', end, listeners);
  element.addEventListener('contextmenu', event => { if (finger?.axis) claim(event); }, listeners);
  element.addEventListener('wheel', event => {
    // Intercept before Ghostty's independent wheel handlers: the outer attach
    // enables mouse capture even if the app is not requesting mouse reports.
    claim(event);
    if (!active() || options.pinching() || event.ctrlKey || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
    stopInertia();
    const grid = options.grid();
    const height = grid.rect.height / grid.rows;
    if (!height) return;
    const step = height * LINES_PER_WHEEL;
    const scale = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? step :
      event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? grid.rect.height : 1;
    const { steps, rest } = scrollSteps(wheelPixels - event.deltaY * scale, step);
    wheelPixels = rest;
    wheel(steps, event, grid, (event.shiftKey ? 4 : 0) | (event.altKey ? 8 : 0));
  }, listeners);
  button.addEventListener('click', event => {
    if (!active()) return;
    stopMotion();
    statusVersion++;
    atBottom = false;
    const keyboard = event.detail === 0;
    void options.send({ action: 'bottom' }).then(offset => {
      if (!active()) return;
      atBottom = offset === 0;
      button.hidden = true;
      if (keyboard) options.focusInput();
    }, error => { if (active()) options.reportError(error); });
  }, { signal: options.signal });
  const reset = () => {
    finger = undefined;
    stopMotion();
  };
  const jumpToReply = () => {
    if (!active()) return;
    reset();
    const version = ++statusVersion;
    atBottom = false;
    void options.send({ action: 'pi-reply' }).then(offset => {
      if (!active() || statusVersion !== version) return;
      atBottom = offset === 0;
      button.hidden = !offset;
    }, error => {
      if (active()) {
        options.reportError(error);
        readPosition();
      }
    });
  };
  const close = () => {
    reset();
    window.clearTimeout(timer);
    timer = 0;
    button.hidden = true;
  };
  options.signal.addEventListener('abort', close, { once: true });
  // An unconfirmed host viewport may show scrollback even if Ghostty has a VT cursor.
  return { reset, close, readPosition, jumpToReply, atBottom: () => atBottom && !sending,
    rendered: () => { if (!atBottom || !button.hidden) readPosition(); } };
}
