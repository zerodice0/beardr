import { UrlRegexProvider, type Terminal } from '@zerodice0/ghostty-web';

export type TerminalPoint = { clientX: number; clientY: number };
type LinkHit = { link: string; key: string };

function httpUrl(link: string | null) {
  if (!link) return;
  try {
    const url = new URL(link);
    if (url.protocol === 'https:' || url.protocol === 'http:') return url.href;
  } catch { /* Not a usable destination. */ }
}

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

type BufferLine = NonNullable<ReturnType<Terminal['buffer']['active']['getLine']>>;
const tailUrl = /https?:\/\/[\w.~-]+(?::\d+)?[/?#][\w.\-~:/?#@!$&*+,;=%]*$/i;
// Match the renderer's URL alphabet and trailing punctuation rules.
const leadingFragment = /^[\w.\-~:/?#@!$&*+,;=%]+/;
const trailingPunctuation = /[.,;!?)\]]+$/;
const listMarker = /^(?:[-+*]|\d{1,9}[.)]) +(?:\[[ xX]\] +)?/;
const distinctScheme = /^[a-z][\w+.-]*:(?:\/\/|[^/]|$)/i;
const standalonePath = /^(?:\.{1,2}|~)?\//;
const singlePathSegment = /^\/[\w~]*[._-][\w~.-]+$/;
const inlineLabel = /^[\p{L}\p{N}_-]+[:：]$/u;
const closers = new Map([['(', ')'], ['[', ']'], ['<', '>'], ['"', '"']]);
const separator = /^([-=_*~.])\1+$/;
const pathEvidence = /(?:\/[\w~%-]|[?&][\w%-]+=|#[\w%-]|%[0-9a-f]{2})/i;
const queryValue = /[?&][\w%-]+=[^?#&]*$/;
const queryValueStart = /[?&][\w%-]+=$/;
const nestedHttp = /^https?:\/\//i;
const maxLinkRows = 24;

function inferredLink(terminal: Terminal, hitRow: number, hitCol: number): LinkHit | undefined {
  const buffer = terminal.buffer.active;
  const cache = new Map<number, { line: BufferLine; text: string; end: number } | undefined>();
  function read(y: number) {
    if (!cache.has(y)) {
      const line = buffer.getLine(y);
      // Keep unprinted columns, but not the spacer that belongs to a wide glyph.
      // Track the edge in cells independently of the text used for matching.
      let row = '';
      let end = 0;
      if (line) for (let x = 0; x < line.length;) {
        const cell = line.getCell(x);
        const chars = cell?.getChars() || ' ';
        row += chars;
        x += cell?.getWidth() === 2 ? 2 : 1;
        if (chars.trim()) end = x;
      }
      const text = row.trimEnd();
      cache.set(y, line && text ? { line, text, end } : undefined);
    }
    return cache.get(y);
  }
  // A redraw (herdr) or a TUI's own wrapping (pi) can erase the VT wrap flag.
  // Only infer joins at the terminal edge or pi's default one-cell right margin.
  let result: LinkHit | undefined;
  for (let y = hitRow; y >= Math.max(0, hitRow - maxLinkRows + 1); y--) {
    const first = read(y);
    if (!first) break;
    const margin = terminal.cols - first.end;
    if (margin < 0 || margin > 1 || first.line.isWrapped) {
      if (y === hitRow) continue;
      break;
    }
    const url = tailUrl.exec(first.text);
    if (!url) continue;
    const prefix = first.text.slice(0, url.index);
    const indent = prefix.length - prefix.trimStart().length;
    const marker = listMarker.exec(prefix.slice(indent));
    const opening = prefix.slice(indent + (marker?.[0].length ?? 0));
    const closing = closers.get(opening.slice(-1));
    const label = closing ? opening.slice(0, -1) : opening;
    // pi moves preceding words to a separate row before breaking a long token.
    // At the physical edge the shell can instead wrap a URL after any prefix.
    if (margin === 1 && (indent < margin || (label && !inlineLabel.test(label)))) continue;
    const urlCol = first.end - url[0].length;
    const last = first.line.getCell(first.end - 1);
    if (!last || first.line.getCell(urlCol)?.getHyperlinkId() || last.getHyperlinkId()) continue;
    const sameStyle = (cell: ReturnType<BufferLine['getCell']>) => cell && !cell.getHyperlinkId() &&
      cell.getFgColor() === last.getFgColor() && cell.getBgColor() === last.getBgColor() &&
      cell.isUnderline() === last.isUnderline() && cell.isBold() === last.isBold() && cell.isItalic() === last.isItalic();
    const underlined = last.isUnderline();
    let link = url[0];
    let hitOffset = y === hitRow && hitCol >= urlCol && hitCol < first.end ? hitCol - urlCol : -1;
    let added = false;
    for (let next = y + 1; next < Math.min(buffer.length, y + maxLinkRows); next++) {
      const part = read(next);
      if (!part || part.line.isWrapped) break;
      const content = part.text.trimStart();
      const leading = part.text.length - content.length;
      const token = leadingFragment.exec(content)?.[0];
      if (!token || listMarker.test(content) || separator.test(token)) break;
      if (distinctScheme.test(token) && !(queryValueStart.test(link) && nestedHttp.test(token))) break;
      const suffix = content.slice(token.length);
      const tokenEnd = leading + token.length;
      const full = !suffix && tokenEnd === first.end;
      // Lists replace the marker with spaces; wrapped code drops the two-cell
      // prefix added to the original line, but retains the outer margin.
      const expected = indent + (marker?.[0].length ?? 0);
      const codeContinuation = !marker && indent === margin + 2 && leading === margin;
      const shellContinuation = margin === 0 && leading === 0;
      if ((!shellContinuation && leading !== expected && !codeContinuation) || tokenEnd > first.end ||
        !sameStyle(part.line.getCell(leading)) || !sameStyle(part.line.getCell(tokenEnd - 1))) break;
      // A short unstyled directory path could be a separate line. A full row,
      // matching underline, or a single filename-like segment is better evidence.
      if (!full && !underlined && !suffix && standalonePath.test(token) &&
        !singlePathSegment.test(token.replace(trailingPunctuation, ''))) break;
      const inlineEnd = (closing && suffix.startsWith(closing)) ||
        (/^\w[\w.-]*$/.test(token) && /^\p{Script=Hangul}/u.test(suffix)) ||
        (/\/\d+$/.test(link) && /^\d+$/.test(token) && /^\s+\p{Script=Hangul}/u.test(suffix));
      // Even after a full intermediate row, a bare word followed by prose may
      // start a separate sentence. Require specific URL evidence in that case.
      if (!full && !underlined && !pathEvidence.test(token) && !inlineEnd &&
        !(!suffix && (added || queryValue.test(link)))) break;
      if (next === hitRow && hitCol >= leading && hitCol < tokenEnd) hitOffset = link.length + hitCol - leading;
      link += token;
      added = true;
      if (!full) break;
    }
    const trimmed = link.replace(trailingPunctuation, '');
    if (added && hitOffset >= 0 && hitOffset < trimmed.length) {
      const href = httpUrl(trimmed);
      // Keep looking up: a scheme inside a continuation is not a new start.
      if (href) result = { link: href, key: `${buffer.type}:url:${y}:${urlCol}` };
    }
  }
  return result;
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
      const link = httpUrl(activeRow < 0 ? wasm.getScrollbackHyperlinkUri(bufferRow, col) : wasm.getHyperlinkUri(activeRow, col));
      return link ? { key: `${buffer.type}:osc:${id}`, link } : undefined;
    }

    // Prefer real VT wrap metadata; otherwise check whether a redraw left a
    // URL at the edge with a plausible continuation on the next physical row.
    let start = bufferRow;
    let end = bufferRow;
    while (start > 0 && buffer.getLine(start)?.isWrapped) start--;
    while (end + 1 < buffer.length && buffer.getLine(end + 1)?.isWrapped) end++;
    if (start === end) {
      const inferred = inferredLink(terminal, bufferRow, col);
      if (inferred) return inferred;
    }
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
      const link = match && httpUrl(match.text);
      if (match && link) hitLink = { link, key: `${buffer.type}:url:${start}:${match.range.start.x}` };
    });
    return hitLink;
  };
}

export function openTerminalLink(link: string) {
  const url = httpUrl(link);
  if (url) window.open(url, '_blank', 'noopener,noreferrer');
}
