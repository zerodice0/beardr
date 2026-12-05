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

/** Intercept both clipboard paths before Ghostty's input handler wraps or emits the text. */
export function bindTerminalPaste(container: HTMLElement, terminal: { hasBracketedPaste(): boolean; paste(text: string): void },
  dialog: HTMLDialogElement, ready: () => boolean, onLimit: () => void, signal: AbortSignal) {
  let previous: { text: string; source: 'paste' | 'beforeinput'; at: number } | undefined;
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
  function paste(event: Event, text: string, source: 'paste' | 'beforeinput') {
    event.preventDefault();
    event.stopImmediatePropagation();
    if (!text || !ready() || dialog.open) return;
    const now = performance.now();
    // Some mobile keyboards deliver both events for one paste. Do not suppress repeats from one source.
    if (previous?.source !== source && previous?.text === text && now - previous.at < 100) {
      previous = undefined;
      return;
    }
    previous = { text, source, at: now };
    const bracketed = terminal.hasBracketedPaste();
    const plain = sanitizePaste(text, bracketed);
    if (!fitsPaste(plain)) onLimit();
    else if (needsPasteConfirmation(plain, bracketed)) {
      pending = plain;
      dialog.showModal();
    } else if (plain) terminal.paste(plain);
  }
  container.addEventListener('paste', event => {
    paste(event, event.clipboardData?.getData('text/plain') ?? '', 'paste');
  }, { capture: true, signal });
  container.addEventListener('beforeinput', event => {
    if (event.inputType === 'insertFromPaste' || event.inputType === 'insertFromPasteAsQuotation' || event.inputType === 'insertFromDrop') {
      paste(event, event.dataTransfer?.getData('text/plain') || event.data || '', 'beforeinput');
    }
  }, { capture: true, signal });
  return cancel;
}
