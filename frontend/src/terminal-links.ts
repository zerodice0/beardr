import { UrlRegexProvider, type Terminal } from '@zerodice0/ghostty-web';

type Point = { clientX: number; clientY: number };

export function terminalLinkHit(terminal: Terminal, canvas: HTMLCanvasElement) {
  const urls = new UrlRegexProvider(terminal);
  return (point: Point): { link: string | null } | undefined => {
    const wasm = terminal.wasmTerm;
    if (!wasm || document.elementFromPoint(point.clientX, point.clientY) !== canvas) return;
    const { left, top, width, height } = canvas.getBoundingClientRect();
    if (!width || !height) return;
    const col = Math.floor((point.clientX - left) * terminal.cols / width);
    const row = Math.floor((point.clientY - top) * terminal.rows / height);
    if (col < 0 || col >= terminal.cols || row < 0 || row >= terminal.rows) return;

    // Match Ghostty's visible rows, including local scrollback. Host scrollback
    // arrives as normal terminal output and needs no separate coordinate shift.
    const activeRow = row - Math.max(0, Math.floor(terminal.getViewportY()));
    const bufferRow = wasm.getScrollbackLength() + activeRow;
    const line = terminal.buffer.active.getLine(bufferRow);
    const cell = line?.getCell(col);
    if (!line || !cell) return;
    if (cell.getHyperlinkId()) {
      // The explicit OSC 8 destination wins even when its label looks like a URL.
      return { link: activeRow < 0 ? wasm.getScrollbackHyperlinkUri(bufferRow, col) : wasm.getHyperlinkUri(activeRow, col) };
    }

    // The regex provider returns offsets in UTF-16, not cell indices.
    let offset = col;
    for (let x = 0; x < col; x++) {
      if ((line.getCell(x)?.getCodepoint() ?? 0) > 0xffff) offset++;
    }
    let link: string | undefined;
    urls.provideLinks(bufferRow, links => {
      link = links?.find(({ range }) => offset >= range.start.x && offset <= range.end.x)?.text;
    });
    if (link) return { link };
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
