export const KEY_REPEAT_DELAY = 400;
export const KEY_REPEAT_INTERVAL = 50;

const moved = (event: PointerEvent, start: { x: number; y: number }) => Math.hypot(event.clientX - start.x, event.clientY - start.y) > 9;

export function bindKeyGesture(button: HTMLButtonElement, press: () => void | Promise<void>, canRepeat = () => false): () => void {
  let gesture: { pointer: number; x: number; y: number; repeated: boolean } | undefined;
  let timeout: number | undefined;
  let lastPress = Promise.resolve();

  const cancel = () => {
    window.clearTimeout(timeout);
    gesture = undefined;
  };
  button.addEventListener('pointerdown', event => {
    if (!event.isPrimary || event.button !== 0) return;
    cancel();
    const current: NonNullable<typeof gesture> = { pointer: event.pointerId, x: event.clientX, y: event.clientY, repeated: false };
    gesture = current;
    // Keep the terminal's input focused when a pointer uses the key bar.
    event.preventDefault();
    button.setPointerCapture(event.pointerId);
    if (canRepeat()) {
      const repeat = async () => {
        await lastPress;
        if (gesture !== current || !canRepeat()) return;
        current.repeated = true;
        lastPress = Promise.resolve(press());
        await lastPress;
        if (gesture === current) timeout = window.setTimeout(repeat, KEY_REPEAT_INTERVAL);
      };
      timeout = window.setTimeout(repeat, KEY_REPEAT_DELAY);
    }
  });
  button.addEventListener('pointermove', event => {
    if (gesture?.pointer === event.pointerId && moved(event, gesture)) cancel();
  });
  button.addEventListener('pointerup', event => {
    if (gesture?.pointer !== event.pointerId) return;
    const activate = !gesture.repeated && !moved(event, gesture);
    cancel();
    if (activate) lastPress = Promise.resolve(press());
  });
  button.addEventListener('pointercancel', cancel);
  button.addEventListener('lostpointercapture', cancel);
  // The key was handled by pointerup. Suppress the native tap so Android
  // won't reopen a hidden keyboard on the textarea that still has focus.
  // Do not cancel touchstart: a swipe over the keys must still scroll.
  button.addEventListener('touchend', event => event.preventDefault(), { passive: false });
  button.addEventListener('contextmenu', event => event.preventDefault());
  button.addEventListener('click', event => {
    if (event.detail === 0) lastPress = Promise.resolve(press());
  });
  return cancel;
}
