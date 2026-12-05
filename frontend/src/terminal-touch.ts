import { openTerminalLink, type TerminalPoint, type terminalLinkHit } from './terminal-links.ts';

const TAP_TIME = 300;
const TAP_SLOP = 8;
const moved = (a: TerminalPoint, b: TerminalPoint) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) >= TAP_SLOP;

export function bindTerminalTouch(container: HTMLElement, canvas: HTMLCanvasElement, signal: AbortSignal,
  linkAt: ReturnType<typeof terminalLinkHit>) {
  let tap: { start: Touch; time: number; link: NonNullable<ReturnType<typeof linkAt>>; cancelled: boolean } | undefined;
  const capture = { capture: true, signal };
  const cancellable = { ...capture, passive: false };
  let handledTouch = -Infinity;
  let lastPointerType = '';
  container.addEventListener('pointerdown', event => { lastPointerType = event.pointerType; }, capture);
  const suppressTouchMouse = (event: MouseEvent) => {
    if (event.timeStamp - handledTouch >= 800) return;
    const { sourceCapabilities, pointerType } = event as PointerEvent & { sourceCapabilities?: { firesTouchEvents: boolean } };
    // Safari can send a plain compatibility MouseEvent after a handled tap.
    if (!(sourceCapabilities?.firesTouchEvents ?? ((pointerType || lastPointerType) === 'touch'))) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  container.addEventListener('mousedown', suppressTouchMouse, cancellable);
  container.addEventListener('click', suppressTouchMouse, cancellable);
  document.addEventListener('touchstart', event => {
    handledTouch = -Infinity;
    lastPointerType = 'touch';
    const start = event.touches[0];
    if (event.touches.length !== 1 || !start || event.target !== canvas) {
      if (tap) tap.cancelled = true;
      return;
    }
    const link = linkAt(start);
    tap = link ? { start, time: event.timeStamp, link, cancelled: false } : undefined;
  }, capture);
  document.addEventListener('touchmove', event => {
    const point = event.touches[0];
    if (tap && (!point || event.touches.length !== 1 || moved(tap.start, point))) tap.cancelled = true;
  }, capture);
  container.addEventListener('touchend', event => {
    const candidate = tap;
    tap = undefined;
    if (!candidate || event.defaultPrevented || !event.cancelable || event.touches.length) return;
    // The scroll and pinch handlers run before this handler and claim drags.
    // Only link touches bypass Ghostty's normal touchend-to-keyboard route.
    handledTouch = event.timeStamp;
    event.preventDefault();
    event.stopPropagation();
    if (candidate.cancelled || event.timeStamp - candidate.time > TAP_TIME) return;
    const end = Array.from(event.changedTouches).find(touch => touch.identifier === candidate.start.identifier);
    if (!end || moved(candidate.start, end)) return;
    const target = linkAt(end);
    if (target?.key === candidate.link.key && target.link === candidate.link.link) openTerminalLink(target.link);
  }, cancellable);
  document.addEventListener('touchcancel', () => { tap = undefined; }, capture);
  container.addEventListener('contextmenu', event => {
    if (!tap) return;
    tap.cancelled = true;
    event.preventDefault();
    event.stopPropagation();
  }, cancellable);
}
