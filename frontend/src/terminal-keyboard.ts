import type { Terminal } from '@zerodice0/ghostty-web';
import { openTerminalLink } from './terminal-links.ts';

const TAP_TIME = 300;
const TAP_SLOP = 8;
type Point = { clientX: number; clientY: number };

type Cursor = { x: number; y: number; visible: boolean };
type Grid = { cols: number; rows: number; rect: Pick<DOMRect, 'left' | 'top' | 'width' | 'height'> };

export function cursorHit(point: Point, cursor: Cursor, grid: Grid, visibleAt: (x: number, y: number) => boolean) {
  const { cols, rows, rect } = grid;
  if (!cursor.visible || cursor.x < 0 || cursor.x >= cols || cursor.y < 0 || cursor.y >= rows ||
      !rect.width || !rect.height) return false;
  const width = rect.width / cols;
  const height = rect.height / rows;
  const x = rect.left + (cursor.x + 0.5) * width;
  const y = rect.top + (cursor.y + 0.5) * height;
  return Math.abs(point.clientX - x) <= width / 2 + Math.min(8, width / 2) &&
    Math.abs(point.clientY - y) <= height / 2 + Math.min(5, height / 3) && visibleAt(x, y);
}

export function visibleCursorHit(terminal: Terminal, canvas: HTMLCanvasElement, point: Point) {
  // The renderer draws the VT cursor only at the live viewport, with blinking off here.
  if (terminal.viewportY !== 0) return false;
  const cursor = terminal.wasmTerm?.getCursor();
  return !!cursor && cursorHit(point, cursor, { cols: terminal.cols, rows: terminal.rows, rect: canvas.getBoundingClientRect() },
    (x, y) => document.elementFromPoint(x, y) === canvas && document.elementFromPoint(point.clientX, point.clientY) === canvas);
}

type TapTarget = { link: string | null } | 'cursor';

export function bindTerminalTouch(element: HTMLElement, canvas: HTMLCanvasElement, signal: AbortSignal,
  targetAt: (point: Point) => TapTarget | undefined, openKeyboard: () => void) {
  let tap: { start: Touch; time: number; target: TapTarget } | undefined;
  let lastPointerType = '';
  let lastTouchEnd = -Infinity;
  let touching = false;
  const capture = { capture: true, signal };
  const cancellable = { ...capture, passive: false };
  const touchMouse = (event: MouseEvent) => {
    const { sourceCapabilities, pointerType } = event as PointerEvent & { sourceCapabilities?: { firesTouchEvents: boolean } };
    // The compatibility mousedown may be a plain MouseEvent in Safari.
    return sourceCapabilities?.firesTouchEvents ?? (pointerType ? pointerType === 'touch' :
      lastPointerType === 'touch' && (touching || event.timeStamp - lastTouchEnd < 800));
  };
  element.addEventListener('pointerdown', event => { lastPointerType = event.pointerType; }, capture);
  // Track every finger before the terminal's existing scroll and pinch recognizers claim events.
  document.addEventListener('touchstart', event => {
    const start = event.touches[0];
    touching = Array.from(event.touches).some(touch => touch.target instanceof Node && element.contains(touch.target));
    if (touching) lastPointerType = 'touch';
    const target = event.target === canvas && event.touches.length === 1 && start ? targetAt(start) : undefined;
    tap = target ? { start, time: event.timeStamp, target } : undefined;
  }, capture);
  element.addEventListener('touchmove', event => {
    const point = event.touches[0];
    if (tap && (!point || event.touches.length !== 1 || moved(tap.start, point))) tap = undefined;
  }, capture);
  function moved(start: Point, end: Point) {
    return Math.hypot(start.clientX - end.clientX, start.clientY - end.clientY) >= TAP_SLOP;
  }
  function finish(event: TouchEvent) {
    if (touching) lastTouchEnd = event.timeStamp;
    touching = Array.from(event.touches).some(touch => touch.target instanceof Node && element.contains(touch.target));
  }
  document.addEventListener('touchend', finish, capture);
  document.addEventListener('touchcancel', event => { tap = undefined; finish(event); }, capture);
  element.addEventListener('touchend', event => {
    const candidate = tap;
    tap = undefined;
    // Replace Ghostty's unconditional canvas focus but keep its cancellation of
    // the native tap. The synthetic mousedown could otherwise focus the editor
    // (or the contenteditable container), even on a non-cursor tap.
    const cancelled = event.defaultPrevented || !event.cancelable;
    event.preventDefault();
    event.stopPropagation();
    if (cancelled || !candidate || event.touches.length || event.timeStamp - candidate.time > TAP_TIME) return;
    const end = Array.from(event.changedTouches).find(touch => touch.identifier === candidate.start.identifier);
    if (!end || moved(candidate.start, end)) return;
    const target = targetAt(end);
    if (target === 'cursor' && candidate.target === 'cursor') openKeyboard();
    // Resolve both endpoints to the same destination and open it in the native
    // touchend handler, without awaiting work or changing editor focus.
    if (typeof target === 'object' && typeof candidate.target === 'object' && target.link === candidate.target.link) {
      openTerminalLink(target.link);
    }
  }, cancellable);
  const suppressTouchMouse = (event: MouseEvent) => {
    if (!touchMouse(event)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  element.addEventListener('mousedown', suppressTouchMouse, cancellable);
  element.addEventListener('click', suppressTouchMouse, cancellable);
  element.addEventListener('contextmenu', event => {
    if (!touching && !touchMouse(event)) return;
    tap = undefined;
    // The renderer's mouse-only menu focuses its textarea, which is not a
    // keyboard-open gesture on touch. Keep the real mouse path unchanged.
    event.preventDefault();
    event.stopPropagation();
  }, cancellable);
}
