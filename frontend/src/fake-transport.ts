import fixture from '../fixtures/herdr-0.9.5.json' with { type: 'json' };
import demo from '../fixtures/demo-panes.json' with { type: 'json' };
import { orderedInput, type HostStatus, type OutputSearchRequest, type OutputSearchResult, type PaneInfo, type Stream, type StreamEnd, type Transport } from './transport.ts';

const panes = demo.panes as PaneInfo[];
const bindings: Record<string, unknown> = demo.bindings;

export function fixtureBytes(): Uint8Array {
  return Uint8Array.from(atob(fixture.attachBase64), char => char.charCodeAt(0));
}

export type DemoInput = { kind: 'raw'; data: string } | { kind: 'logical'; keys: readonly string[] };

export class FakeTransport implements Transport {
  #active = new Map<PaneInfo, (reason: StreamEnd) => void>();
  #encoder = new TextEncoder();
  #record?: (input: DemoInput) => void | Promise<void>;
  constructor(record?: (input: DemoInput) => void | Promise<void>) { this.#record = record; }

  /** Demo search over the recorded pane text; a demo has no shared viewport to move. */
  async searchOutput(request: OutputSearchRequest): Promise<OutputSearchResult> {
    const rows = fixture.paneText.split('\n');
    const needle = request.query.trim().toLowerCase();
    const hits = rows.flatMap((text, row) => text.toLowerCase().includes(needle) ? [{ row, text: text.trim() }] : []).reverse();
    const viewport = Math.min(rows.length, 40);
    const matches = hits.slice(0, 100).map(({ row, text }) => request.source === 'viewport' ? { row, text } : {
      row, text, fromBottom: rows.length - 1 - row, offsetFromBottom: 0 });
    return { source: request.source ?? 'scrollback', matches, total: hits.length, searchedRows: rows.length,
      complete: true, maxRows: 1000, scroll: { offsetFromBottom: 0, maxOffsetFromBottom: 0, viewportRows: viewport } };
  }

  async listPanes(): Promise<PaneInfo[]> {
    return structuredClone(panes);
  }

  async listHosts(): Promise<HostStatus[]> {
    const hosts = new Map(panes.map(pane => [pane.host.id, pane.host]));
    return [...hosts.values()].map(host => ({
      ...host, status: host.id === 'local' ? 'local' : 'connected', stale: false, updatedAt: null,
    }));
  }

  attach(hostId: string, terminalId: string, _cols: number, _rows: number,
    opts: { takeover?: boolean }): Stream {
    const pane = panes.find(item => item.host.id === hostId && item.terminalId === terminalId);
    if (!pane) throw new Error('이 pane을 찾을 수 없습니다.');
    const previous = this.#active.get(pane);
    if (previous && !opts.takeover) throw new Error('이미 이 pane에 연결되어 있습니다.');
    previous?.({ kind: 'takeover' });
    let controller!: ReadableStreamDefaultController<{ data: Uint8Array; offset: number }>;
    let reportReady!: (ready: boolean) => void;
    let reportEnd!: (reason: StreamEnd) => void;
    const inputReady = new Promise<boolean>(resolve => { reportReady = resolve; });
    const ended = new Promise<StreamEnd>(resolve => { reportEnd = resolve; });
    let ready = false;
    let closed = false;
    let rejectSend: ((error: Error) => void) | undefined;
    let offset = 0;
    const output = new ReadableStream<{ data: Uint8Array; offset: number }>({
      start: value => { controller = value; },
    });
    const push = (data: Uint8Array) => {
      if (!closed) controller.enqueue({ data, offset: offset += data.byteLength });
    };
    const finish = (reason: StreamEnd) => {
      if (closed) return;
      closed = true;
      rejectSend?.(new Error('입력을 보내는 중에 연결이 끊겼습니다.'));
      this.#active.delete(pane);
      reportReady(false);
      reportEnd(reason);
      controller.close();
    };
    const enqueue = orderedInput(() => ready && !closed);
    const sendInput = (send: () => Promise<void>) => enqueue(async () => {
      const disconnected = new Promise<never>((_, reject) => { rejectSend = reject; });
      try { await Promise.race([disconnected, send()]); }
      finally { rejectSend = undefined; }
    });
    this.#active.set(pane, finish);
    push(fixtureBytes());
    push(this.#encoder.encode(`\x1b[?7h\x1b[${fixture.paneText.trimEnd().split('\n').length + 2};1H\x1b[38;2;145;221;203mbeardr›\x1b[0m `));
    queueMicrotask(() => {
      if (closed) return;
      ready = true;
      reportReady(true);
    });
    return {
      output: { [Symbol.asyncIterator]: () => output.values({ preventCancel: true }) },
      inputReady, ended,
      close: () => finish({ kind: 'normal' }),
      write: data => sendInput(async () => {
        await this.#record?.({ kind: 'raw', data });
        // Echo demo text, not VT reports from the terminal emulator.
        const begin = '\x1b[200~';
        const end = '\x1b[201~';
        const paste = data.startsWith(begin) && data.endsWith(end) ? data.slice(begin.length, -end.length) : undefined;
        if (paste !== undefined || !data.includes('\x1b')) {
          const text = (paste ?? data).replace(/\p{Cc}/gu, char =>
            char === '\r' || char === '\n' ? '\r\n' : char === '\t' ? '    ' : char === '\x7f' ? '\b \b' : '');
          if (text) push(this.#encoder.encode(text));
        }
      }),
      sendKeys: keys => {
        const copy = [...keys];
        return sendInput(async () => {
          await this.#record?.({ kind: 'logical', keys: copy });
          push(this.#encoder.encode(`\r\n\x1b[38;2;145;221;203mkey›\x1b[0m ${copy.join(' ')}\r\nbeardr› `));
        });
      },
      resize: () => {},
      ack: () => {},
    };
  }

  async readKeybindings(hostId: string, path = '~/.pi/agent/keybindings.json'): Promise<string | null> {
    return path === '~/.pi/agent/keybindings.json' && Object.hasOwn(bindings, hostId) ? JSON.stringify(bindings[hostId]) : null;
  }
}
