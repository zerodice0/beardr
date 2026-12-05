import type { GhosttyCell, Terminal } from '@zerodice0/ghostty-web';
import { terminalBufferStart, terminalCell, type TerminalPoint } from './terminal-links.ts';

type Range = { first: number; last: number };
type Cells = { cells: GhosttyCell[]; grapheme: (col: number) => string };

function rowCells(terminal: Terminal, row: number): Cells | undefined {
  const wasm = terminal.wasmTerm;
  if (!wasm) return;
  const buffer = terminal.buffer.active;
  const absoluteRow = terminalBufferStart(terminal) + row;
  const activeRow = absoluteRow - (buffer.length - terminal.rows);
  const cells = activeRow < 0 ? wasm.getScrollbackLine(absoluteRow) : wasm.getLine(activeRow);
  if (!cells) return;
  return { cells, grapheme: col => activeRow < 0 ? wasm.getScrollbackGraphemeString(absoluteRow, col) : wasm.getGraphemeString(activeRow, col) };
}

function cellRange(line: Cells, col: number): Range {
  const first = line.cells[col - 1]?.width === 2 ? col - 1 : col;
  return { first, last: first + (line.cells[first]?.width === 2 ? 1 : 0) };
}

function wordRange(line: Cells, col: number): Range | undefined {
  function word(x: number) {
    const code = line.cells[x]?.codepoint;
    return !!code && !/\s/u.test(String.fromCodePoint(code));
  }
  // Ghostty's private mouse word matcher recognizes only ASCII; use whitespace
  // boundaries and treat the two columns of a wide glyph as one character.
  const { first, last } = cellRange(line, col);
  if (!word(first)) return;
  let from = first;
  let to = last;
  for (let x = first - 1; x >= 0;) {
    const prev = cellRange(line, x);
    if (!word(prev.first)) break;
    from = prev.first;
    x = from - 1;
  }
  while (word(to + 1)) to = cellRange(line, to + 1).last;
  return { first: from, last: to };
}

function selectedText(terminal: Terminal, selection: Range) {
  const { cols } = terminal;
  const firstRow = Math.floor(selection.first / cols);
  const lastRow = Math.floor(selection.last / cols);
  let text = '';
  for (let y = firstRow; y <= lastRow; y++) {
    const line = rowCells(terminal, y);
    let row = '';
    let lastPrinted = 0;
    const end = y === lastRow ? selection.last % cols : cols - 1;
    for (let x = y === firstRow ? selection.first % cols : 0; x <= end; x++) {
      const cell = line?.cells[x];
      if (line && cell?.codepoint) {
        row += cell.grapheme_len ? line.grapheme(x) : String.fromCodePoint(cell.codepoint);
        lastPrinted = row.length;
      } else row += ' ';
      if (cell?.width === 2) x++; // Do not insert a space after a wide character.
    }
    const buffer = terminal.buffer.active;
    const absoluteRow = terminalBufferStart(terminal) + y;
    if (y > firstRow && !buffer.getLine(absoluteRow)?.isWrapped) text += '\n';
    // Keep printed spaces at a soft wrap, but not unprinted cells (for example
    // when a wide glyph wraps before reaching the last column).
    text += y < lastRow && buffer.getLine(absoluteRow + 1)?.isWrapped ? row.slice(0, lastPrinted) : row.trimEnd();
  }
  return text;
}

function selectedRows(terminal: Terminal, selection: Range) {
  const first = Math.floor(selection.first / terminal.cols);
  const last = Math.floor(selection.last / terminal.cols);
  const rows: string[] = [];
  for (let y = first; y <= last; y++) {
    const line = rowCells(terminal, y);
    rows.push(line?.cells.map((cell, x) => cell.grapheme_len ? line.grapheme(x) :
      cell.codepoint ? String.fromCodePoint(cell.codepoint) : ' ').join('') ?? '');
  }
  return rows;
}

async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const previous = document.activeElement;
    if (previous instanceof HTMLElement && (previous.isContentEditable || previous.matches('textarea, input'))) {
      // Keep the focused terminal editor (and its virtual keyboard) in place
      // when the browser supports supplying clipboard data on the copy event.
      let copied = false;
      const onCopy = (event: ClipboardEvent) => {
        if (!event.clipboardData) return;
        event.clipboardData.setData('text/plain', text);
        event.preventDefault();
        event.stopImmediatePropagation();
        copied = true;
      };
      document.addEventListener('copy', onCopy, true);
      try { if (document.execCommand('copy') && copied) return true; } catch { /* Try the textarea. */ }
      finally { document.removeEventListener('copy', onCopy, true); }
    }
    const input = document.createElement('textarea');
    input.className = 'visually-hidden';
    input.readOnly = true;
    input.inputMode = 'none';
    input.tabIndex = -1;
    input.setAttribute('aria-label', '복사할 텍스트');
    input.value = text;
    document.body.append(input);
    try {
      input.focus({ preventScroll: true });
      input.select();
      input.setSelectionRange(0, text.length);
      return document.execCommand('copy');
    } catch { return false; }
    finally {
      input.remove();
      if (previous instanceof HTMLElement && previous.isConnected && !previous.hidden) previous.focus({ preventScroll: true });
    }
  }
}

export function createTerminalSelection(terminal: Terminal, canvas: HTMLCanvasElement, container: HTMLElement,
  button: HTMLButtonElement, signal: AbortSignal, onError: () => void) {
  let anchor: Range | undefined;
  let selected: Range | undefined;
  let snapshot = '';
  let renderedRows: string[] | undefined;
  // beardr.1's programmatic select() indexes from the start of the buffer
  // instead of the visible viewport. Do not interfere with its mouse selection.
  const marks = Array.from({ length: 3 }, () => {
    const mark = document.createElement('span');
    mark.className = 'terminal-touch-highlight';
    mark.setAttribute('aria-hidden', 'true');
    mark.hidden = true;
    container.append(mark);
    return mark;
  });
  function clear() {
    anchor = selected = undefined;
    snapshot = '';
    renderedRows = undefined;
    marks.forEach(mark => { mark.hidden = true; });
    button.hidden = true;
  }
  function draw(range: Range) {
    const { cols, rows } = terminal;
    const firstRow = Math.floor(range.first / cols);
    const lastRow = Math.floor(range.last / cols);
    const firstCol = range.first % cols;
    const lastCol = range.last % cols + 1;
    const canvasBox = canvas.getBoundingClientRect();
    const box = container.getBoundingClientRect();
    const w = canvasBox.width / cols;
    const h = canvasBox.height / rows;
    const drawBox = (mark: HTMLElement, x: number, y: number, width: number, height: number) => {
      mark.hidden = !width || !height;
      Object.assign(mark.style, { left: `${canvasBox.left - box.left + x * w}px`, top: `${canvasBox.top - box.top + y * h}px`,
        width: `${width * w}px`, height: `${height * h}px` });
    };
    drawBox(marks[0], firstCol, firstRow, (firstRow === lastRow ? lastCol : cols) - firstCol, 1);
    drawBox(marks[1], 0, firstRow + 1, cols, Math.max(0, lastRow - firstRow - 1));
    drawBox(marks[2], 0, lastRow, lastCol, Number(lastRow !== firstRow));
  }
  function start(point: TerminalPoint) {
    if (document.elementFromPoint(point.clientX, point.clientY) !== canvas) return false;
    const hit = terminalCell(terminal, canvas, point);
    if (!hit) return false;
    const { col, row } = hit;
    const line = rowCells(terminal, row);
    const word = line && wordRange(line, col);
    if (!word) return false;
    const base = row * terminal.cols;
    anchor = selected = { first: base + word.first, last: base + word.last };
    draw(selected);
    return true;
  }
  function extend(point: TerminalPoint) {
    if (!anchor) return;
    const hit = terminalCell(terminal, canvas, point);
    if (!hit) return;
    const { cols, rows } = terminal;
    const row = Math.max(0, Math.min(rows - 1, hit.row));
    const col = Math.max(0, Math.min(cols - 1, hit.col));
    const line = rowCells(terminal, row);
    const cell = line ? cellRange(line, col) : { first: col, last: col };
    selected = { first: Math.min(anchor.first, row * cols + cell.first), last: Math.max(anchor.last, row * cols + cell.last) };
    draw(selected);
  }
  function finish() {
    if (!selected) return;
    snapshot = selectedText(terminal, selected);
    if (!snapshot) { clear(); return; }
    renderedRows = selectedRows(terminal, selected);
    anchor = undefined;
    button.hidden = false;
    const rects = marks.filter(mark => !mark.hidden).map(mark => mark.getBoundingClientRect());
    const first = rects[0];
    const last = rects[rects.length - 1];
    const viewport = window.visualViewport;
    const gap = 6;
    const top = (viewport?.offsetTop ?? 0) + gap;
    const left = (viewport?.offsetLeft ?? 0) + gap;
    const right = left + (viewport?.width ?? innerWidth) - gap * 2;
    const bottom = top + (viewport?.height ?? innerHeight) - gap * 2;
    const { width, height } = button.getBoundingClientRect();
    const box = container.getBoundingClientRect();
    const bound = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));
    const x = bound(last.right - width, Math.max(left, box.left), Math.min(right, box.right) - width);
    const clampY = (value: number) => bound(value, top, bottom - height);
    const options = [
      { x, y: last.bottom + gap }, { x, y: first.top - gap - height },
      { x: first.left - width - gap, y: clampY(first.top) },
      { x: last.right + gap, y: clampY(last.bottom - height) },
    ];
    const fits = ({ x, y }: { x: number; y: number }) => x >= left && x + width <= right && y >= top && y + height <= bottom;
    const overlaps = ({ x, y }: { x: number; y: number }) => rects.some(rect =>
      x < rect.right && x + width > rect.left && y < rect.bottom && y + height > rect.top);
    const inTerminal = options.find(point => fits(point) && !overlaps(point) &&
      point.x >= box.left && point.x + width <= box.right && point.y >= box.top && point.y + height <= box.bottom);
    const position = inTerminal ?? options.find(point => fits(point) && !overlaps(point)) ?? { x, y: clampY(last.bottom + gap) };
    button.style.left = `${position.x}px`;
    button.style.top = `${position.y}px`;
  }
  // Suppress pointer focus, not activation: the native button is still in
  // the tab order and supports keyboard and assistive-technology clicks.
  button.addEventListener('mousedown', event => event.preventDefault(), { signal });
  button.addEventListener('click', async () => {
    const text = snapshot;
    if (!text) return;
    clear();
    if (!await copyText(text) && !signal.aborted) onError();
  }, { signal });
  button.addEventListener('keydown', event => {
    if (event.key === 'Escape') { event.preventDefault(); clear(); }
  }, { signal });
  terminal.onScroll(clear);
  terminal.onResize(clear);
  window.visualViewport?.addEventListener('resize', clear, { signal });
  signal.addEventListener('abort', () => { clear(); marks.forEach(mark => mark.remove()); }, { once: true });
  function checkOutput() {
    if (!selected || !renderedRows) return;
    if (selectedRows(terminal, selected).some((row, index) => row !== renderedRows?.[index])) clear();
  }
  return { start, extend, finish, clear, checkOutput, visible: () => selected !== undefined };
}
