import { UrlRegexProvider, type Terminal } from '@zerodice0/ghostty-web';

export type TerminalPoint = { clientX: number; clientY: number };
export type LinkHit = { link: string; key: string; confirmHost?: string };

function parseHttpUrl(link: string | null) {
  if (!link) return;
  try {
    const url = new URL(link);
    if (url.protocol === 'https:' || url.protocol === 'http:') return url;
  } catch { /* Not a usable destination. */ }
}

const httpUrl = (link: string | null) => parseHttpUrl(link)?.href;

function comparisonHref(source: string, parsed: URL) {
  const parts = /^https?:\/\/([^/?#\\]+)([\s\S]*)$/i.exec(source);
  if (!parts || /[\uFEFF\\\t\r\n]/u.test(source)) return;
  const [, authority, suffix] = parts;
  const hostAndPort = authority.slice(authority.lastIndexOf('@') + 1);
  if (hostAndPort.endsWith(':')) return; // Some clients reject an explicitly empty port.
  const rawHost = hostAndPort.replace(/:\d+$/, '');
  // Clients can disagree on legacy IPv4, embedded IPv4 and transitional IDNA.
  if (/^\d+(?:\.\d+){3}$/.test(parsed.hostname) && rawHost !== parsed.hostname) return;
  if (/^\[::ffff:[\da-f]+:[\da-f]+\]$/i.test(parsed.hostname) || rawHost.startsWith('[') && rawHost.includes('.')) return;
  try {
    if (/[ßẞς\u200C\u200D]/u.test(decodeURIComponent(rawHost))) return;
  } catch { return; }
  // Clients disagree on how to encode malformed escapes and literal path/fragment characters.
  const path = suffix.split(/[?#]/, 1)[0];
  if (/[|^]/.test(path) || /%(?![\da-f]{2})/i.test(suffix)) return;
  const fragment = suffix.indexOf('#');
  if (fragment !== -1 && /[ "<>`]|[^\p{ASCII}]/u.test(suffix.slice(fragment + 1))) return;
  // Checking the serialized delimiters also preserves an empty query or fragment.
  return /[?#]/.test(parsed.href) ? parsed.href : parsed.href.replace(/\/$/, '');
}

export function osc8ConfirmationHost(label: string | undefined, destination: string): string | undefined {
  const actual = new URL(destination);
  if (label?.includes('\uFEFF') || destination.includes('\uFEFF')) return actual.hostname;
  const text = label?.trim();
  if (text) {
    const scheme = /^[a-z][a-z\d+.-]*:/i.test(text);
    const hostWithPort = /^[^/?#:@]+:\d+(?:[/?#]|$)/.test(text) && !/^https?:/i.test(text);
    const source = scheme && !hostWithPort ? text : `https://${text}`;
    const visible = parseHttpUrl(source);
    const comparable = visible && comparisonHref(source, visible);
    if (comparable && comparable === comparisonHref(destination.trim(), actual)) return;
  }
  return actual.hostname;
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

function osc8Link(terminal: Terminal, row: number, col: number, line: BufferLine, viewportStart: number): LinkHit | undefined {
  const wasm = terminal.wasmTerm!;
  const buffer = terminal.buffer.active;
  const history = buffer.length - terminal.rows;
  const uriAt = (y: number, x: number) => y < history
    ? wasm.getScrollbackHyperlinkUri(y, x) : wasm.getHyperlinkUri(y - history, x);
  const id = line.getCell(col)?.getHyperlinkId();
  const uri = uriAt(row, col);
  if (!uri) return;
  const link = httpUrl(uri);
  if (!link) return;
  const viewportEnd = viewportStart + terminal.rows;

  // Ghostty currently exposes hyperlink IDs as a flag, so also compare the
  // raw URI to keep neighboring links with different destinations separate.
  let remaining = 4096;
  function read(direction: -1 | 1) {
    const text: string[] = [];
    let y = row;
    let x = col;
    let part: BufferLine | undefined = line;
    while (part) {
      if (x < 0) {
        part = buffer.getLine(--y);
        if (!part) break;
        x = part.length - 1;
      } else if (x >= part.length) {
        part = buffer.getLine(++y);
        x = 0;
      }
      // The trailing cell of a wide glyph belongs to the glyph, not its own link.
      if (x > 0 && part?.getCell(x - 1)?.getWidth() === 2) x--;
      const cell = part?.getCell(x);
      if (!cell || cell.getHyperlinkId() !== id || uriAt(y, x) !== uri) break;
      if (--remaining < 0 || y < viewportStart || y >= viewportEnd || cell.isInvisible()) { remaining = -1; break; }
      if (direction < 0 || y !== row || x !== col) {
        text.push(y < history ? wasm.getScrollbackGraphemeString(y, x) : wasm.getGraphemeString(y - history, x));
      }
      x += direction === 1 && cell.getWidth() === 2 ? 2 : direction;
    }
    return direction === -1 ? text.reverse().join('') : text.join('');
  }
  const label = read(-1) + read(1);
  return { link, key: `${buffer.type}:osc:${id}`, confirmHost: osc8ConfirmationHost(remaining < 0 ? undefined : label, uri) };
}

export function terminalLinkHit(terminal: Terminal, canvas: HTMLCanvasElement) {
  // Use the renderer's own URL rules on one logical line, with soft-wrapped
  // physical rows presented as a single row to the provider.
  let codepoints: number[] = [];
  const urls = new UrlRegexProvider({ buffer: { active: { getLine: () => ({
    length: codepoints.length,
    getCell: x => ({ getCodepoint: () => codepoints[x] }),
  }) } } });
  return (point: TerminalPoint): LinkHit | 'blocked' | undefined => {
    const wasm = terminal.wasmTerm;
    if (!wasm || document.elementFromPoint(point.clientX, point.clientY) !== canvas) return;
    const hit = terminalCell(terminal, canvas, point);
    if (!hit) return;
    const { col, row } = hit;
    const buffer = terminal.buffer.active;
    const viewportStart = terminalBufferStart(terminal);
    const bufferRow = viewportStart + row;
    const line = buffer.getLine(bufferRow);
    if (!line?.getCell(col)) return;
    const oscCol = col > 0 && line.getCell(col - 1)?.getWidth() === 2 ? col - 1 : col;
    // A blocked OSC 8 destination still occupies the cell, even over a URL label.
    if (line.getCell(oscCol)?.getHyperlinkId()) return osc8Link(terminal, bufferRow, oscCol, line, viewportStart) ?? 'blocked';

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
    let hitLink: LinkHit | 'blocked' | undefined;
    urls.provideLinks(start, links => {
      const match = links?.find(({ range }) => offset >= range.start.x && offset <= range.end.x);
      if (!match) return;
      const link = httpUrl(match.text);
      hitLink = link ? { link, key: `${buffer.type}:url:${start}:${match.range.start.x}` } : 'blocked';
    });
    return hitLink;
  };
}

export function localPageAddress(origin: string, url: URL, port: number, ticket: string) {
  const target = new URL(origin);
  if (target.protocol !== 'https:' || !target.hostname.endsWith('.ts.net') ||
    !Number.isInteger(port) || port < 1 || port > 65535 || !/^[0-9a-f]{64}$/.test(ticket)) return;
  target.port = String(port);
  if (target.origin === origin) return;
  return `${target.origin}/.beardr/open#${ticket}${url.href.slice(url.origin.length)}`;
}

export function openTerminalLink(link: string, hostId: string, report: (message: string) => void) {
  const url = parseHttpUrl(link);
  if (!url) return;
  if (!['localhost', 'localhost.', '127.0.0.1', '[::1]'].includes(url.hostname)) {
    window.open(url.href, '_blank', 'noopener,noreferrer');
    return;
  }
  if (hostId !== 'local' || !location.hostname.endsWith('.ts.net') || location.protocol !== 'https:' ||
    url.protocol !== 'http:' || url.username || url.password) {
    report('게이트웨이 PC의 HTTP 링크만 Tailscale 경로에서 열 수 있습니다.');
    return;
  }
  // Reserve the new tab during the click, before awaiting the one-use ticket.
  const tab = window.open('about:blank', '_blank');
  if (!tab) { report('페이지를 열려면 브라우저에서 팝업을 허용하세요.'); return; }
  tab.opener = null;
  tab.document.title = '로컬 페이지';
  tab.document.body.textContent = '호스트의 페이지를 여는 중입니다.';
  void fetch('/api/local-page', {
    method: 'POST', cache: 'no-store', credentials: 'same-origin', redirect: 'error',
    headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ hostId, port: Number(url.port || 80) }),
  }).then(async response => {
    if (!response.ok) throw Error();
    const { port, ticket } = await response.json();
    const address = localPageAddress(location.origin, url, port, ticket);
    if (!address) throw Error();
    if (!tab.closed) tab.location.replace(address);
  }).catch(() => {
    tab.close();
    report('페이지를 열 수 없습니다. 호스트에서 허용한 포트와 Tailscale Serve 설정을 확인하세요.');
  });
}
