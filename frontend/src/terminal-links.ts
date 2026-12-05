import { UrlRegexProvider, type Terminal } from '@zerodice0/ghostty-web';

export type TerminalPoint = { clientX: number; clientY: number };
type LinkHit = { link: string | null; key: string };

export function terminalCell(terminal: Terminal, canvas: HTMLCanvasElement, point: TerminalPoint) {
  const { left, top, width, height } = canvas.getBoundingClientRect();
  if (!width || !height) return;
  const col = Math.floor((point.clientX - left) * terminal.cols / width);
  const row = Math.floor((point.clientY - top) * terminal.rows / height);
  return { col, row };
}

export function terminalBufferStart(terminal: Terminal) {
  return Math.max(0, terminal.buffer.active.length - terminal.rows - Math.floor(terminal.getViewportY()));
}

export function terminalLinkHit(terminal: Terminal, canvas: HTMLCanvasElement) {
  // Use the renderer's own URL rules on one logical line, with soft-wrapped
  // physical rows presented as a single row to the provider.
  let codepoints: number[] = [];
  const urls = new UrlRegexProvider({ buffer: { active: { getLine: () => ({
    length: codepoints.length,
    getCell: x => ({ getCodepoint: () => codepoints[x] }),
  }) } } });
  return (point: TerminalPoint): LinkHit | undefined => {
    const wasm = terminal.wasmTerm;
    if (!wasm || document.elementFromPoint(point.clientX, point.clientY) !== canvas) return;
    const hit = terminalCell(terminal, canvas, point);
    if (!hit) return;
    const { col, row } = hit;
    const buffer = terminal.buffer.active;
    const bufferRow = terminalBufferStart(terminal) + row;
    const activeRow = bufferRow - (buffer.length - terminal.rows);
    const line = buffer.getLine(bufferRow);
    const cell = line?.getCell(col);
    if (!line || !cell) return;
    const id = cell.getHyperlinkId();
    if (id) {
      // An explicit OSC 8 destination takes precedence even over a URL label.
      return { key: `${buffer.type}:osc:${id}`,
        link: activeRow < 0 ? wasm.getScrollbackHyperlinkUri(bufferRow, col) : wasm.getHyperlinkUri(activeRow, col) };
    }

    // isWrapped is set on the continuation row. A hard newline must never join URLs.
    let start = bufferRow;
    let end = bufferRow;
    while (start > 0 && buffer.getLine(start)?.isWrapped) start--;
    while (end + 1 < buffer.length && buffer.getLine(end + 1)?.isWrapped) end++;
    codepoints = [];
    let offset = 0;
    let extraUtf16 = 0;
    for (let y = start; y <= end; y++) {
      const part = y === bufferRow ? line : buffer.getLine(y);
      if (!part) return;
      for (let x = 0; x < part.length; x++) {
        if (y === bufferRow && x === col) offset = codepoints.length + extraUtf16;
        const code = part.getCell(x)?.getCodepoint() ?? 0;
        codepoints.push(code);
        if (code > 0xffff) extraUtf16++;
      }
    }
    let hitLink: LinkHit | undefined;
    urls.provideLinks(start, links => {
      const match = links?.find(({ range }) => offset >= range.start.x && offset <= range.end.x);
      if (match) hitLink = { link: match.text, key: `${buffer.type}:url:${start}:${match.range.start.x}` };
    });
    return hitLink;
  };
}

export function openTerminalLink(link: string | null) {
  if (!link) return;
  let url: URL;
  try { url = new URL(link); } catch { return; }
  if (url.protocol === 'https:' || url.protocol === 'http:') {
    window.open(url.href, '_blank', 'noopener,noreferrer');
  }
}
