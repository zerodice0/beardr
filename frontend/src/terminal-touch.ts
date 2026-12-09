import type { LinkHit, TerminalPoint, terminalLinkHit } from './terminal-links.ts';
import { terminalGridCell, type TerminalGrid } from './terminal-scroll.ts';
import type { createTerminalSelection } from './terminal-selection.ts';

const TAP_TIME = 300;
const TAP_SLOP = 8;
const HOLD_TIME = 500;
const moved = (a: TerminalPoint, b: TerminalPoint) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) >= TAP_SLOP;

type Cell = NonNullable<ReturnType<typeof terminalGridCell>>;
const report = ({ column, row }: Cell, button: 0 | 32, end = 'M') => `\x1b[<${button};${column + 1};${row + 1}${end}`;

export function canReportTouch(inputReady: boolean, atBottom: boolean, demo: boolean) {
  return inputReady && atBottom && !demo;
}

export function touchClickReport(point: TerminalPoint, grid: TerminalGrid): string | undefined {
  const cell = terminalGridCell(point, grid);
  if (cell) return report(cell, 0) + report(cell, 0, 'm');
}

export function beginTouchDrag(start: TerminalPoint, grid: () => TerminalGrid, send: (data: string, first?: boolean) => void) {
  let last = terminalGridCell(start, grid());
  if (!last) return;
  send(report(last, 0), true);
  function takeRelease(point?: TerminalPoint) {
    if (!last) return;
    const cell = (point && terminalGridCell(point, grid())) || last;
    last = undefined;
    return report(cell, 0, 'm');
  }
  return {
    takeRelease,
    move(point: TerminalPoint) {
      if (!last) return;
      const next = terminalGridCell(point, grid());
      if (next && (next.column !== last.column || next.row !== last.row)) {
        last = next;
        send(report(next, 32));
      }
    },
    finish(point?: TerminalPoint) {
      const data = takeRelease(point);
      if (data) send(data);
    },
  };
}

export function bindTerminalTouch(container: HTMLElement, canvas: HTMLCanvasElement, signal: AbortSignal,
  linkAt: ReturnType<typeof terminalLinkHit>, openLink: (hit: LinkHit) => void, selection: ReturnType<typeof createTerminalSelection>,
  keyboard: { hit: (point: TerminalPoint) => boolean; open: () => void },
  dpad: { readonly open: boolean; close: (restoreFocus?: boolean) => void },
  mouse: { enabled: () => boolean; available: () => boolean; grid: () => TerminalGrid;
    stopScroll: () => void; send: (data: string, first?: boolean) => void }) {
  const targetAt = (point: TerminalPoint) => {
    const link = linkAt(point);
    return { link, cursor: typeof link !== 'object' && keyboard.hit(point) };
  };
  type Stroke = { start: Touch; point: Touch; time: number; target?: ReturnType<typeof targetAt>;
    cancelled: boolean; held: boolean; dragged: boolean; dismiss: boolean; mouse: boolean;
    mouseDrag?: ReturnType<typeof beginTouchDrag> };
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
      tap?.mouseDrag?.finish();
      if (tap || event.target === canvas) selection.clear();
      tap = undefined; // Let the terminal's pinch handler take over.
      return;
    }
    if (!start || event.target !== canvas) return;
    handledTouch = -Infinity;
    lastPointerType = 'touch';
    const dismiss = selection.visible();
    if (!dpad.open) selection.clear();
    const candidate: Stroke = { start, point: start, time: event.timeStamp, target: dismiss ? undefined : targetAt(start),
      cancelled: false, held: false, dragged: false, dismiss, mouse: mouse.enabled() };
    tap = candidate;
    if (candidate.mouse) return;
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
      if (tap.mouse && !dpad.open && mouse.available()) {
        tap.mouseDrag = beginTouchDrag(tap.start, mouse.grid, mouse.send);
        if (tap.mouseDrag) mouse.stopScroll();
      }
    }
    if (tap.mouseDrag) {
      if (mouse.enabled() && mouse.available()) tap.mouseDrag.move(point);
      else tap.mouseDrag.finish();
      claim(event);
    }
  }, cancellable);
  document.addEventListener('touchend', event => {
    const candidate = tap;
    tap = undefined;
    window.clearTimeout(holdTimer);
    if (!candidate || event.touches.length) return;
    const end = Array.from(event.changedTouches).find(touch => touch.identifier === candidate.start.identifier);
    if (candidate.mouseDrag) {
      candidate.mouseDrag.finish(mouse.available() ? end : undefined);
      handledTouch = event.timeStamp;
      claim(event);
      return;
    }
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
      if (!from && !to && mouse.available()) {
        const data = touchClickReport(end, mouse.grid());
        if (data) mouse.send(data, true);
      }
      if (start?.cursor && target.cursor) keyboard.open();
    }
  }, cancellable);
  document.addEventListener('touchcancel', event => {
    if (tap?.mouseDrag) {
      tap.mouseDrag.finish();
      handledTouch = event.timeStamp;
      claim(event);
    }
    if (tap) selection.clear();
    tap = undefined;
    window.clearTimeout(holdTimer);
  }, cancellable);
  container.addEventListener('contextmenu', event => {
    const recentTouch = event.timeStamp - handledTouch < 800 && touchMouse(event);
    if (!tap && !recentTouch && (event as PointerEvent).pointerType !== 'touch') return;
    if (tap) tap.cancelled = true;
    claim(event);
  }, cancellable);
  document.addEventListener('wheel', event => {
    if (event.target instanceof Node && container.contains(event.target)) selection.clear();
  }, capture);
  function takeDragRelease() {
    const data = tap?.mouseDrag?.takeRelease();
    tap = undefined;
    window.clearTimeout(holdTimer);
    return data;
  }
  signal.addEventListener('abort', takeDragRelease, { once: true });
  return takeDragRelease;
}
