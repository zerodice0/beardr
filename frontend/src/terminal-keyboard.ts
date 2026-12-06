import type { Terminal } from '@zerodice0/ghostty-web';
import type { TerminalPoint } from './terminal-links.ts';

const KEYBOARD_INSET = 100;
const VIEWPORT_TOLERANCE = 48;

export function bindTerminalKeyboard(terminal: Terminal, host: HTMLElement, input: HTMLTextAreaElement | null,
  signal: AbortSignal) {
  const mobile = window.matchMedia('(pointer: coarse)').matches;
  const viewport = window.visualViewport;
  let closedHeight: number | undefined;
  let baselineWidth: number | undefined;
  let occluded = false;
  let renewing = false;
  let resetPending = false;
  let resetTimer: number | undefined;
  const height = () => !viewport || viewport.scale === 1 ? viewport?.height ?? window.innerHeight : undefined;
  const width = () => viewport?.width ?? window.innerWidth;

  function resetMode() {
    if (!input || (terminal.isComposing && document.activeElement === input)) return;
    input.inputMode = 'none';
    resetPending = false;
    closedHeight = undefined;
    baselineWidth = undefined;
    occluded = false;
  }

  function afterComposition() {
    if (!resetPending) return;
    // Ghostty processes compositionend on the host and may commit the last
    // syllable in a timer. Let it finish before changing the native editor.
    window.clearTimeout(resetTimer);
    resetTimer = window.setTimeout(resetMode, 0);
  }

  function closeKeyboard() {
    resetPending = true;
    resetMode();
    afterComposition();
  }

  if (mobile && input) {
    resetMode();
    // Ghostty's host is also contenteditable and can receive native focus.
    host.inputMode = 'none';
    input.addEventListener('blur', () => { if (!renewing) closeKeyboard(); }, { signal });
    host.addEventListener('compositionend', afterComposition, { signal });
    const resized = () => {
      const visibleHeight = height();
      if (closedHeight === undefined || visibleHeight === undefined) return;
      const visibleWidth = width();
      if (visibleWidth !== baselineWidth) {
        // Rotating or resizing the window is not a keyboard dismissal.
        baselineWidth = visibleWidth;
        closedHeight = visibleHeight;
        occluded = false;
        return;
      }
      const inset = closedHeight - visibleHeight;
      if (inset >= KEYBOARD_INSET) occluded = true;
      // Back restores the viewport without necessarily blurring the textarea.
      // Ignore page zoom and small changes such as browser chrome moving.
      if (occluded && inset <= VIEWPORT_TOLERANCE) closeKeyboard();
    };
    viewport?.addEventListener('resize', resized, { signal });
    window.addEventListener('resize', resized, { signal });
    signal.addEventListener('abort', () => {
      window.clearTimeout(resetTimer);
      host.removeAttribute('inputmode');
    }, { once: true });
  }

  return function focusTerminalKeyboard() {
    // Only explicit gestures call this. Renew Android's native focus even
    // when Back left the editor focused, without interrupting an active IME.
    if (terminal.isComposing) return;
    renewing = true;
    try {
      if (input && document.activeElement === input) terminal.blur();
      if (mobile && input) {
        if (closedHeight === undefined) {
          closedHeight = height();
          baselineWidth = width();
        }
        resetPending = false;
        window.clearTimeout(resetTimer);
        input.inputMode = 'text';
      }
      terminal.focus();
    } finally { renewing = false; }
  };
}

type Cursor = { x: number; y: number; visible: boolean };
type Grid = { cols: number; rows: number; rect: Pick<DOMRect, 'left' | 'top' | 'width' | 'height'> };

export function cursorHit(point: TerminalPoint, cursor: Cursor, grid: Grid, visibleAt: (x: number, y: number) => boolean) {
  const { cols, rows, rect } = grid;
  if (!cursor.visible || cursor.x < 0 || cursor.x >= cols || cursor.y < 0 || cursor.y >= rows ||
      !rect.width || !rect.height) return false;
  const width = rect.width / cols;
  const height = rect.height / rows;
  const x = rect.left + (cursor.x + 0.5) * width;
  const y = rect.top + (cursor.y + 0.5) * height;
  return Math.abs(point.clientX - x) <= width / 2 + Math.min(8, width / 2) &&
    Math.abs(point.clientY - y) <= height / 2 + Math.min(5, height / 3) && visibleAt(x, y);
}

function editorBorder(line: string | undefined, cols: number, arrow: '↑' | '↓') {
  return !!line && line.length === cols &&
    (/^[─━═]+$/u.test(line) || new RegExp(`^─+ ${arrow} \\d+ more ─*$`, 'u').test(line));
}

export function piEditorRows(cursorRow: number, cols: number, rows: number,
  lineAt: (row: number) => string | undefined) {
  if (cursorRow < 0 || cursorRow >= rows) return;
  // pi's editor shows at most 30% of the terminal height (at least five rows).
  // Require both separators even on the caret row: a TUI can hide a cursor
  // anywhere on the screen, including in output rather than an editor.
  const maxLines = Math.max(5, Math.floor(rows * 0.3));
  let top = cursorRow - 1;
  let bottom = cursorRow + 1;
  while (top >= 0 && cursorRow - top <= maxLines && !editorBorder(lineAt(top), cols, '↑')) top--;
  while (bottom < rows && bottom - cursorRow <= maxLines && !editorBorder(lineAt(bottom), cols, '↓')) bottom++;
  if (top >= 0 && bottom < rows && bottom - top <= maxLines + 1) return { top, bottom };
}

export function keyboardTargetHit(terminal: Terminal, canvas: HTMLCanvasElement, point: TerminalPoint, pi: boolean) {
  if (terminal.getViewportY() !== 0 || document.elementFromPoint(point.clientX, point.clientY) !== canvas) return false;
  const { wasmTerm, cols, rows } = terminal;
  const cursor = wasmTerm?.getCursor();
  if (!wasmTerm || !cursor) return false;
  const rect = canvas.getBoundingClientRect();
  const visibleAt = (x: number, y: number) => document.elementFromPoint(x, y) === canvas;
  if (pi && rect.width && rect.height && cursor.x >= 0 && cursor.x < cols) {
    // pi still moves the VT cursor to the editor caret when it hides the cursor.
    const row = Math.floor((point.clientY - rect.top) * rows / rect.height);
    const caretY = rect.top + (cursor.y + 0.5) * rect.height / rows;
    const editor = piEditorRows(cursor.y, cols, rows,
      y => wasmTerm.getLine(y)?.map(cell => String.fromCodePoint(cell.codepoint || 32)).join(''));
    if (editor) return editor.top < row && row < editor.bottom && visibleAt(point.clientX, caretY);
  }
  return cursorHit(point, cursor, { cols, rows, rect }, visibleAt);
}
