import { isMediaAttachment } from './attachment-media.ts';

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

export function clipboardMedia(data: Pick<DataTransfer, 'items' | 'files'> | null): File | undefined {
  if (!data) return undefined;
  for (const item of data.items) {
    if (item.kind === 'file') {
      const file = item.getAsFile();
      if (file && isMediaAttachment(file)) return file;
    }
  }
  return Array.from(data.files).find(isMediaAttachment);
}

type PasteEvent = { text: string; image?: Pick<File, 'size' | 'type'>; source: 'paste' | 'beforeinput'; at: number };

export function isCompanionPaste(previous: PasteEvent | undefined, current: PasteEvent): boolean {
  if (!previous || previous.source === current.source || current.at - previous.at >= 100) return false;
  if (current.image) return previous.image?.size === current.image.size && previous.image.type === current.image.type;
  return previous.text === current.text || Boolean(previous.image && !current.text);
}

/** Intercept both clipboard paths before Ghostty's input handler wraps or emits the text. */
export function bindTerminalPaste(container: HTMLElement, terminal: { hasBracketedPaste(): boolean; paste(text: string): void; commitComposition?(): void },
  dialog: HTMLDialogElement, ready: () => boolean, onLimit: () => void, onImage: (file: File) => void, signal: AbortSignal) {
  let previous: PasteEvent | undefined;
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
    const file = clipboardMedia(data);
    const text = data?.getData('text/plain') || fallbackText;
    const current = { text, image: file, source, at: performance.now() };
    // Do not delay text input while waiting for a potential second event.
    // Suppress a matching event from the other source, not repeats from the same source.
    if (isCompanionPaste(previous, current)) {
      previous = undefined;
      return;
    }
    if (file) {
      previous = current;
      onImage(file);
      return;
    }
    if (!text || !ready()) return;
    previous = current;
    const bracketed = terminal.hasBracketedPaste();
    const plain = sanitizePaste(text, bracketed);
    if (!fitsPaste(plain)) onLimit();
    else if (needsPasteConfirmation(plain, bracketed)) {
      // The dialog takes focus, which would otherwise discard the provisional text.
      terminal.commitComposition?.();
      pending = plain;
      dialog.showModal();
    } else if (plain) terminal.paste(plain);
  }
  container.addEventListener('paste', event => {
    paste(event, event.clipboardData, 'paste');
  }, { capture: true, signal });
  container.addEventListener('dragover', event => {
    if (event.dataTransfer?.types.includes('Files')) event.preventDefault();
  }, { capture: true, signal });
  container.addEventListener('drop', event => {
    if (event.dataTransfer?.types.includes('Files')) paste(event, event.dataTransfer, 'paste');
  }, { capture: true, signal });
  container.addEventListener('beforeinput', event => {
    if (event.inputType === 'insertFromPaste' || event.inputType === 'insertFromPasteAsQuotation' || event.inputType === 'insertFromDrop') {
      paste(event, event.dataTransfer, 'beforeinput', event.data ?? '');
    }
  }, { capture: true, signal });
  return cancel;
}
