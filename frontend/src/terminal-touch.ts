import type { LinkHit, TerminalPoint, terminalLinkHit } from './terminal-links.ts';
import { terminalGridCell, type TerminalGrid } from './terminal-scroll.ts';
import type { createTerminalSelection } from './terminal-selection.ts';

const TAP_TIME = 300;
const TAP_SLOP = 8;
const HOLD_TIME = 500;
const moved = (a: TerminalPoint, b: TerminalPoint) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) >= TAP_SLOP;

export function touchClickReport(point: TerminalPoint, grid: TerminalGrid): string | undefined {
  const cell = terminalGridCell(point, grid);
  if (!cell) return;
  const coordinate = `${cell.column + 1};${cell.row + 1}`;
  return `\x1b[<0;${coordinate}M\x1b[<0;${coordinate}m`;
}

export function bindTerminalTouch(container: HTMLElement, canvas: HTMLCanvasElement, signal: AbortSignal,
  linkAt: ReturnType<typeof terminalLinkHit>, openLink: (hit: LinkHit) => void, selection: ReturnType<typeof createTerminalSelection>,
  keyboard: { hit: (point: TerminalPoint) => boolean; open: () => void },
  dpad: { readonly open: boolean; close: (restoreFocus?: boolean) => void }, sendClick: (point: TerminalPoint) => void) {
  const targetAt = (point: TerminalPoint) => {
    const link = linkAt(point);
    return { link, cursor: typeof link !== 'object' && keyboard.hit(point) };
  };
  type Stroke = { start: Touch; point: Touch; time: number; target?: ReturnType<typeof targetAt>;
    cancelled: boolean; held: boolean; dragged: boolean; dismiss: boolean };
  let tap: Stroke | undefined;
  let holdTimer = 0;
  const capture = { capture: true, signal };
  const cancellable = { ...capture, passive: false };
  let handledTouch = -Infinity;
  let lastPointerType = '';
  function touchMouse(event: MouseEvent) {
    const { sourceCapabilities, pointerType } = event as PointerEvent & { sourceCapabilities?: { firesTouchEvents: boolean } };
    // Safari can send a plain compatibility MouseEvent after a handled tap.
    return sourceCapabilities?.firesTouchEvents ?? ((pointerType || lastPointerType) === 'touch');
  }
  function claim(event: Event) {
    if (event.cancelable) event.preventDefault();
    event.stopImmediatePropagation();
  }
  function dismissPointer(event: MouseEvent) {
    return dpad.open && event.button === 0 && event.target === canvas;
  }
  container.addEventListener('pointerdown', event => {
    lastPointerType = event.pointerType;
    if (dismissPointer(event) && event.pointerType !== 'touch') claim(event);
    else if (event.pointerType === 'mouse') selection.clear();
  }, cancellable);
  container.addEventListener('pointerup', event => {
    if (dismissPointer(event) && event.pointerType !== 'touch') claim(event);
  }, cancellable);
  const suppressTouchMouse = (event: MouseEvent) => {
    if (event.timeStamp - handledTouch >= 800 || !touchMouse(event)) return false;
    claim(event);
    return true;
  };
  for (const type of ['mousedown', 'mouseup'] as const) {
    container.addEventListener(type, event => {
      if (!suppressTouchMouse(event) && dismissPointer(event)) claim(event);
    }, cancellable);
  }
  container.addEventListener('click', event => {
    if (suppressTouchMouse(event)) return;
    if (dismissPointer(event)) {
      claim(event);
      dpad.close(true);
      return;
    }
    if (event.defaultPrevented || event.button !== 0 || (!event.ctrlKey && !event.metaKey)) return;
    if (event.target !== canvas) return;
    // Keep Ghostty's built-in modifier click from bypassing the OSC 8 check.
    claim(event);
    const hit = linkAt(event);
    if (typeof hit === 'object') openLink(hit);
  }, cancellable);
  document.addEventListener('touchstart', event => {
    const start = event.touches[0];
    window.clearTimeout(holdTimer);
    if (event.touches.length !== 1) {
      if (tap || event.target === canvas) selection.clear();
      tap = undefined; // Let the terminal's pinch handler own the entire gesture.
      return;
    }
    if (!start || event.target !== canvas) return;
    handledTouch = -Infinity;
    lastPointerType = 'touch';
    const dismiss = selection.visible();
    if (!dpad.open) selection.clear();
    const candidate: Stroke = { start, point: start, time: event.timeStamp, target: dismiss ? undefined : targetAt(start),
      cancelled: false, held: false, dragged: false, dismiss };
    tap = candidate;
    holdTimer = window.setTimeout(() => {
      if (tap !== candidate || candidate.dragged) return;
      selection.clear();
      candidate.held = selection.start(candidate.point);
    }, HOLD_TIME);
  }, capture);
  document.addEventListener('touchmove', event => {
    const point = event.touches[0];
    if (!tap || !point || event.touches.length !== 1 || point.identifier !== tap.start.identifier) return;
    tap.point = point;
    if (tap.held) {
      tap.dragged ||= moved(tap.start, point);
      if (tap.dragged) selection.extend(point);
      claim(event); // The selection drag takes precedence over terminal scrolling.
    } else if (!tap.dragged && moved(tap.start, point)) {
      selection.clear();
      tap.dragged = true;
      window.clearTimeout(holdTimer);
    }
  }, cancellable);
  document.addEventListener('touchend', event => {
    const candidate = tap;
    tap = undefined;
    window.clearTimeout(holdTimer);
    if (!candidate || event.touches.length) return;
    const end = Array.from(event.changedTouches).find(touch => touch.identifier === candidate.start.identifier);
    const tapped = !candidate.held && !candidate.dragged && !candidate.cancelled && !!end &&
      event.timeStamp - candidate.time <= TAP_TIME && !moved(candidate.start, end);
    if (tapped && dpad.open) {
      handledTouch = event.timeStamp;
      claim(event);
      dpad.close(true);
      return;
    }
    // A hold on a blank cell is not a keyboard tap, but a drag can still scroll.
    const stationaryHold = !candidate.dragged && event.timeStamp - candidate.time >= HOLD_TIME;
    if (candidate.held || stationaryHold || (candidate.dismiss && !candidate.dragged)) {
      handledTouch = event.timeStamp;
      claim(event);
      if (candidate.held) {
        if (end && (candidate.dragged || moved(candidate.start, end))) selection.extend(end);
        selection.finish();
      }
      return;
    }
    if (candidate.dragged) return;
    // A drag still reaches the scroll handler. Even a non-cancelable tap
    // must not reach Ghostty's touchend focus handler.
    const alreadyClaimed = event.defaultPrevented;
    handledTouch = event.timeStamp;
    claim(event);
    if (alreadyClaimed || !tapped) return;
    const start = candidate.target;
    const target = targetAt(end);
    const from = start?.link;
    const to = target.link;
    if (typeof from === 'object' && typeof to === 'object' && to.key === from.key && to.link === from.link) {
      openLink({ ...to, confirmHost: from.confirmHost ?? to.confirmHost });
    } else {
      if (!from && !to) sendClick(end);
      if (start?.cursor && target.cursor) keyboard.open();
    }
  }, cancellable);
  document.addEventListener('touchcancel', () => {
    if (tap) selection.clear();
    tap = undefined;
    window.clearTimeout(holdTimer);
  }, capture);
  container.addEventListener('contextmenu', event => {
    const recentTouch = event.timeStamp - handledTouch < 800 && touchMouse(event);
    if (!tap && !recentTouch && (event as PointerEvent).pointerType !== 'touch') return;
    if (tap) tap.cancelled = true;
    claim(event);
  }, cancellable);
  document.addEventListener('wheel', event => {
    if (event.target instanceof Node && container.contains(event.target)) selection.clear();
  }, capture);
  signal.addEventListener('abort', () => window.clearTimeout(holdTimer), { once: true });
}
