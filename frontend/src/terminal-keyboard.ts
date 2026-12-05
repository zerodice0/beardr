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

export function visibleCursorHit(terminal: Terminal, canvas: HTMLCanvasElement, point: TerminalPoint) {
  // The renderer draws the VT cursor only at the live viewport, with blinking off here.
  if (terminal.getViewportY() !== 0) return false;
  const cursor = terminal.wasmTerm?.getCursor();
  return !!cursor && cursorHit(point, cursor, { cols: terminal.cols, rows: terminal.rows, rect: canvas.getBoundingClientRect() },
    (x, y) => document.elementFromPoint(x, y) === canvas && document.elementFromPoint(point.clientX, point.clientY) === canvas);
}
