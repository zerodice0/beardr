/** Keep tabs and line breaks only inside bracketed paste; strip other C0/C1 controls. */
export function sanitizePaste(text: string, bracketed: boolean): string {
  const plain = text.replace(/\p{Cc}/gu, char => '\t\n\r'.includes(char) ? char : '');
  return bracketed ? plain : plain.replace(/\r\n|[\t\n\r]/g, ' ');
}

/** Intercept both clipboard paths before Ghostty's input handler wraps or emits the text. */
export function bindTerminalPaste(container: HTMLElement, terminal: { hasBracketedPaste(): boolean; paste(text: string): void },
  ready: () => boolean, signal: AbortSignal) {
  let previous: { text: string; source: 'paste' | 'beforeinput'; at: number } | undefined;
  function paste(event: Event, text: string, source: 'paste' | 'beforeinput') {
    event.preventDefault();
    event.stopImmediatePropagation();
    if (!text || !ready()) return;
    const now = performance.now();
    // Some mobile keyboards deliver both events for one paste. Do not suppress repeats from one source.
    if (previous?.source !== source && previous?.text === text && now - previous.at < 100) {
      previous = undefined;
      return;
    }
    previous = { text, source, at: now };
    const plain = sanitizePaste(text, terminal.hasBracketedPaste());
    if (plain) terminal.paste(plain);
  }
  container.addEventListener('paste', event => {
    paste(event, event.clipboardData?.getData('text/plain') ?? '', 'paste');
  }, { capture: true, signal });
  container.addEventListener('beforeinput', event => {
    if (event.inputType === 'insertFromPaste' || event.inputType === 'insertFromPasteAsQuotation' || event.inputType === 'insertFromDrop') {
      paste(event, event.dataTransfer?.getData('text/plain') || event.data || '', 'beforeinput');
    }
  }, { capture: true, signal });
}
