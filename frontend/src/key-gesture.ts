export function bindKeyGesture(button: HTMLButtonElement, press: () => void | Promise<void>, canRepeat: () => boolean): () => void {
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
        if (gesture === current) timeout = window.setTimeout(repeat, 50);
      };
      timeout = window.setTimeout(repeat, 400);
    }
  });
  button.addEventListener('pointermove', event => {
    if (gesture?.pointer === event.pointerId && Math.hypot(event.clientX - gesture.x, event.clientY - gesture.y) > 9) cancel();
  });
  button.addEventListener('pointerup', event => {
    if (gesture?.pointer !== event.pointerId) return;
    const repeated = gesture.repeated;
    cancel();
    if (!repeated) lastPress = Promise.resolve(press());
  });
  button.addEventListener('pointercancel', cancel);
  button.addEventListener('lostpointercapture', cancel);
  button.addEventListener('contextmenu', event => event.preventDefault());
  button.addEventListener('click', event => {
    if (event.detail === 0) lastPress = Promise.resolve(press());
  });
  return cancel;
}
