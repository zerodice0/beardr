export function bindKeyGesture(button: HTMLButtonElement, press: () => void, canRepeat: () => boolean): () => void {
  let gesture: { pointer: number; x: number; y: number; repeated: boolean } | undefined;
  let timeout: number | undefined;
  let interval: number | undefined;

  const cancel = () => {
    window.clearTimeout(timeout);
    window.clearInterval(interval);
    gesture = undefined;
  };
  button.addEventListener('pointerdown', event => {
    if (!event.isPrimary || event.button !== 0) return;
    cancel();
    gesture = { pointer: event.pointerId, x: event.clientX, y: event.clientY, repeated: false };
    // Keep the terminal's input focused when a pointer uses the key bar.
    event.preventDefault();
    button.setPointerCapture(event.pointerId);
    if (canRepeat()) {
      timeout = window.setTimeout(() => {
        if (!gesture) return;
        gesture.repeated = true;
        press();
        interval = window.setInterval(press, 50);
      }, 400);
    }
  });
  button.addEventListener('pointermove', event => {
    if (gesture?.pointer === event.pointerId && Math.hypot(event.clientX - gesture.x, event.clientY - gesture.y) > 9) cancel();
  });
  button.addEventListener('pointerup', event => {
    if (gesture?.pointer !== event.pointerId) return;
    const repeated = gesture.repeated;
    cancel();
    if (!repeated) press();
  });
  button.addEventListener('pointercancel', cancel);
  button.addEventListener('lostpointercapture', cancel);
  button.addEventListener('contextmenu', event => event.preventDefault());
  button.addEventListener('click', event => {
    if (event.detail === 0) press();
  });
  return cancel;
}
