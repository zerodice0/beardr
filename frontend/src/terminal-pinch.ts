import { clampFontSize } from './terminal-preferences.ts';

export function bindTerminalPinch(element: HTMLElement, canvas: HTMLCanvasElement, readFontSize: () => number,
  settle: (size?: number) => void, signal: AbortSignal,
  callbacks: { preview?: (size: number) => void; onPinchStart?: () => void } = {}) {
  let pinch: { ids: readonly [number, number]; distance: number; base: number; preview: number; cancelled: boolean; released: boolean } | undefined;
  const distance = (a: Touch, b: Touch) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);

  function clearPreview() {
    canvas.style.removeProperty('transform');
    canvas.style.removeProperty('transform-origin');
  }
  function claim(event: Event) {
    // Avoid synthesized mouse selection and Ghostty's touchend-to-focus handler.
    if (event.cancelable) event.preventDefault();
    event.stopImmediatePropagation();
  }
  function handleTouch(event: TouchEvent) {
    const touches = Array.from(event.touches).filter(touch => touch.target instanceof Node && element.contains(touch.target));
    if (!pinch) {
      if (event.type !== 'touchstart' || touches.length < 2) return;
      const [first, second] = touches;
      callbacks.onPinchStart?.();
      const base = readFontSize();
      pinch = { ids: [first.identifier, second.identifier], distance: Math.max(1, distance(first, second)),
        base, preview: base, cancelled: false, released: false };
      const { left, top } = canvas.getBoundingClientRect();
      canvas.style.transformOrigin = `${(first.clientX + second.clientX) / 2 - left}px ${(first.clientY + second.clientY) / 2 - top}px`;
    }
    claim(event);
    if (event.type === 'touchcancel' || touches.length > 2) {
      pinch.cancelled = true;
      clearPreview();
    }
    const [first, second] = pinch.ids.map(id => touches.find(touch => touch.identifier === id));
    if (!first || !second) pinch.released = true;
    else if (event.type === 'touchmove' && !pinch.released && !pinch.cancelled) {
      pinch.preview = clampFontSize(pinch.base * distance(first, second) / pinch.distance);
      // Scale the existing frame only; leave cell metrics and PTY size alone.
      canvas.style.transform = `scale(${pinch.preview / pinch.base})`;
      callbacks.preview?.(pinch.preview);
    }
    if (touches.length === 0) {
      const size = pinch.cancelled ? undefined : pinch.preview;
      pinch = undefined;
      clearPreview();
      settle(size);
    }
  }
  const listeners = { capture: true, passive: false, signal };
  for (const type of ['touchstart', 'touchmove', 'touchend', 'touchcancel'] as const) {
    element.addEventListener(type, handleTouch, listeners);
  }
  element.addEventListener('contextmenu', event => { if (pinch) claim(event); }, listeners);
  signal.addEventListener('abort', () => { pinch = undefined; clearPreview(); }, { once: true });
  return () => pinch !== undefined;
}
