// A paste is sent intact or not at all, so its bracketed delimiters never span input requests.
const pasteLimit = 32 * 1024;
const utf8 = new TextEncoder();

export function fitsPaste(text: string): boolean {
  return text.length <= pasteLimit && utf8.encode(text).byteLength <= pasteLimit;
}

/** Keep tabs inside bracketed paste; outside it, convert line breaks to terminal returns. */
export function sanitizePaste(text: string, bracketed: boolean): string {
  const plain = text.replace(/\p{Cc}/gu, char => '\t\n\r'.includes(char) ? char : '');
  return bracketed ? plain : plain.replace(/\r\n|\n/g, '\r').replace(/\t/g, ' ');
}

export function needsPasteConfirmation(text: string, bracketed: boolean): boolean {
  return !bracketed && /[\r\n]/.test(text);
}

function clipboardImage(data: DataTransfer | null): File | undefined {
  if (!data) return undefined;
  for (const item of data.items) {
    if (item.kind === 'file' && item.type.startsWith('image/')) {
      const file = item.getAsFile();
      if (file) return file;
    }
  }
  return Array.from(data.files).find(file => file.type.startsWith('image/'));
}

/** Intercept both clipboard paths before Ghostty's input handler wraps or emits the text. */
export function bindTerminalPaste(container: HTMLElement, terminal: { hasBracketedPaste(): boolean; paste(text: string): void },
  dialog: HTMLDialogElement, ready: () => boolean, onLimit: () => void, onImage: (file: File) => void, signal: AbortSignal) {
  let previous: { text: string; image: boolean; source: 'paste' | 'beforeinput'; at: number } | undefined;
  let pending = '';
  function cancel() {
    pending = '';
    if (dialog.open) dialog.close();
  }
  dialog.addEventListener('cancel', event => { event.preventDefault(); cancel(); }, { signal });
  dialog.querySelector('[data-cancel]')?.addEventListener('click', cancel, { signal });
  dialog.querySelector('[data-confirm]')?.addEventListener('click', () => {
    const text = pending;
    cancel();
    if (text && ready()) terminal.paste(text);
  }, { signal });
  signal.addEventListener('abort', cancel, { once: true });
  function paste(event: Event, data: DataTransfer | null, source: 'paste' | 'beforeinput', fallbackText = '') {
    event.preventDefault();
    event.stopImmediatePropagation();
    if (dialog.open) return;
    const file = clipboardImage(data);
    const text = data?.getData('text/plain') || fallbackText;
    const now = performance.now();
    // Some mobile keyboards deliver both events for one paste. Suppress the
    // companion text event after an image, but not repeats from the same source.
    if (previous && previous.source !== source && (previous.image || (!file && previous.text === text)) && now - previous.at < 100) {
      previous = undefined;
      return;
    }
    if (file) {
      previous = { text: '', image: true, source, at: now };
      onImage(file);
      return;
    }
    if (!text || !ready()) return;
    previous = { text, image: false, source, at: now };
    const bracketed = terminal.hasBracketedPaste();
    const plain = sanitizePaste(text, bracketed);
    if (!fitsPaste(plain)) onLimit();
    else if (needsPasteConfirmation(plain, bracketed)) {
      pending = plain;
      dialog.showModal();
    } else if (plain) terminal.paste(plain);
  }
  container.addEventListener('paste', event => {
    paste(event, event.clipboardData, 'paste');
  }, { capture: true, signal });
  container.addEventListener('beforeinput', event => {
    if (event.inputType === 'insertFromPaste' || event.inputType === 'insertFromPasteAsQuotation' || event.inputType === 'insertFromDrop') {
      paste(event, event.dataTransfer, 'beforeinput', event.data ?? '');
    }
  }, { capture: true, signal });
  return cancel;
}
