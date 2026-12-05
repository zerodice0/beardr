export function bindPaneHeadingGesture(heading: HTMLButtonElement, options: {
  previous(): void;
  adjacent(step: -1 | 1): void;
}) {
  let gesture: { id: number; type: string; x: number; y: number; started: number; drift: number; vertical: number } | undefined;
  let pointerClick: { id: number; type: string; ended: number } | undefined;

  heading.addEventListener('pointerdown', event => {
    if (!event.isPrimary || event.button !== 0) {
      if (gesture) pointerClick = { id: gesture.id, type: gesture.type, ended: event.timeStamp };
      gesture = undefined;
      return;
    }
    pointerClick = undefined;
    gesture = { id: event.pointerId, type: event.pointerType, x: event.clientX, y: event.clientY,
      started: event.timeStamp, drift: 0, vertical: 0 };
    heading.setPointerCapture(event.pointerId);
  });
  heading.addEventListener('pointermove', event => {
    if (event.pointerId !== gesture?.id) return;
    gesture.drift = Math.max(gesture.drift, Math.hypot(event.clientX - gesture.x, event.clientY - gesture.y));
    gesture.vertical = Math.max(gesture.vertical, Math.abs(event.clientY - gesture.y));
  });
  heading.addEventListener('pointerup', event => {
    if (event.pointerId !== gesture?.id) return;
    const { x, y, started, drift, vertical } = gesture;
    gesture = undefined;
    const dx = event.clientX - x;
    const dy = Math.abs(event.clientY - y);
    const swipe = Math.abs(dx) >= 44 && Math.abs(dx) >= 1.5 * Math.max(dy, vertical);
    const moved = Math.max(drift, Math.hypot(dx, dy)) >= 10;
    const hold = !moved && event.timeStamp - started >= 480;
    if (moved || hold) pointerClick = { id: event.pointerId, type: event.pointerType, ended: event.timeStamp };
    if (swipe) options.adjacent(dx < 0 ? 1 : -1);
    else if (hold) options.previous();
  });
  const cancel = (event: PointerEvent) => {
    if (event.pointerId !== gesture?.id) return;
    gesture = undefined;
    pointerClick = { id: event.pointerId, type: event.pointerType, ended: event.timeStamp };
  };
  heading.addEventListener('pointercancel', cancel);
  heading.addEventListener('lostpointercapture', cancel);
  heading.addEventListener('contextmenu', event => {
    if (gesture) event.preventDefault();
  });
  heading.addEventListener('click', event => {
    // Only consume a click attributed to this pointer gesture, not an independent activation.
    if (!pointerClick || !(event instanceof PointerEvent) || !event.pointerType || !event.detail
      || event.pointerId !== pointerClick.id || event.pointerType !== pointerClick.type
      || event.timeStamp < pointerClick.ended || event.timeStamp - pointerClick.ended > 500) return;
    pointerClick = undefined;
    event.preventDefault();
    event.stopImmediatePropagation();
  }, { capture: true });
}
