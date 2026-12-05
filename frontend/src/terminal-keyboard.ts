import type { Terminal } from '@zerodice0/ghostty-web';
import type { TerminalPoint } from './terminal-links.ts';

export function focusTerminalKeyboard(terminal: Terminal, input: HTMLTextAreaElement | null) {
  // Android Back can hide the keyboard without blurring its editor. Make the
  // explicit gesture focus it anew, but never interrupt a live IME composition.
  if (input && document.activeElement === input && !terminal.isComposing) terminal.blur();
  terminal.focus();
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

export function piEditorRowHit(row: number, cursorRow: number, cols: number, rows: number,
  lineAt: (row: number) => string | undefined) {
  if (row < 0 || row >= rows || cursorRow < 0 || cursorRow >= rows) return false;
  if (row === cursorRow) return true;
  // pi's editor shows at most 30% of the terminal height (at least five rows).
  // Require both separators before treating neighbouring rows as part of it.
  const maxLines = Math.max(5, Math.floor(rows * 0.3));
  if (Math.abs(row - cursorRow) >= maxLines) return false;
  let top = cursorRow - 1;
  let bottom = cursorRow + 1;
  while (top >= 0 && cursorRow - top <= maxLines && !editorBorder(lineAt(top), cols, '↑')) top--;
  while (bottom < rows && bottom - cursorRow <= maxLines && !editorBorder(lineAt(bottom), cols, '↓')) bottom++;
  return top >= 0 && bottom < rows && bottom - top <= maxLines + 1 && top < row && row < bottom;
}

export function keyboardTargetHit(terminal: Terminal, canvas: HTMLCanvasElement, point: TerminalPoint, pi: boolean) {
  if (terminal.getViewportY() !== 0 || document.elementFromPoint(point.clientX, point.clientY) !== canvas) return false;
  const { wasmTerm, cols, rows } = terminal;
  const cursor = wasmTerm?.getCursor();
  if (!wasmTerm || !cursor) return false;
  const rect = canvas.getBoundingClientRect();
  const visibleAt = (x: number, y: number) => document.elementFromPoint(x, y) === canvas;
  if (!pi) return cursorHit(point, cursor, { cols, rows, rect }, visibleAt);
  if (!rect.width || !rect.height || cursor.x < 0 || cursor.x >= cols) return false;
  // pi still moves the VT cursor to the editor caret when it hides the cursor.
  const row = Math.floor((point.clientY - rect.top) * rows / rect.height);
  const caretY = rect.top + (cursor.y + 0.5) * rect.height / rows;
  return visibleAt(point.clientX, caretY) && piEditorRowHit(row, cursor.y, cols, rows,
    y => wasmTerm.getLine(y)?.map(cell => String.fromCodePoint(cell.codepoint || 32)).join(''));
}
