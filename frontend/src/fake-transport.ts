import fixture from '../fixtures/herdr-0.9.5.json' with { type: 'json' };
import type { NamedId, PaneInfo, Stream, Transport } from './transport.ts';

const id = (value: string, label = value): NamedId => ({ id: value, label });
const host = id('lab', 'lab');
const work = id('beardr', 'beardr');
const tab = id('dev', '개발');
const pane = (h: NamedId, key: string, label: string, agent?: string, area = work, group = tab): PaneInfo =>
  ({ host: h, workspace: area, tab: group, paneId: key, terminalId: `vt-${key}`, label, agent });
const panes = [
  pane(host, 'p1', 'pi', 'pi'), pane(host, 'p2', '셸'),
  pane(host, 'p3', 'Claude Code', 'claude', work, id('agents', '다른 에이전트')),
  pane(host, 'p4', 'Codex', 'codex', work, id('agents', '다른 에이전트')),
  pane(id('review'), 'p1', 'pi · 키 변경', 'pi', id('bindings', '키 설정'), id('pi')),
  pane(id('quiet'), 'p1', 'pi · 빈 목록', 'pi', id('bindings', '키 설정'), id('pi')),
];
const bindings: Record<string, unknown> = {
  review: { 'app.thinking.cycle': ['ctrl+shift+x', 'shift+tab'] },
  quiet: { 'app.thinking.cycle': [] },
};

export function fixtureBytes(): Uint8Array {
  return Uint8Array.from(atob(fixture.attachBase64), char => char.charCodeAt(0));
}

interface Attachment {
  pane: PaneInfo;
  close(): void;
  push(bytes: Uint8Array): void;
}

export type DemoInput = { kind: 'raw'; data: string } | { kind: 'logical'; keys: readonly string[] };

export class FakeTransport implements Transport {
  #active?: Attachment;
  #encoder = new TextEncoder();
  #record?: (input: DemoInput) => void;
  constructor(record?: (input: DemoInput) => void) { this.#record = record; }

  async listPanes(): Promise<PaneInfo[]> {
    return structuredClone(panes);
  }

  attach(hostId: string, terminalId: string, _cols: number, _rows: number,
    _opts: { takeover?: boolean }): Stream {
    const pane = panes.find(item => item.host.id === hostId && item.terminalId === terminalId);
    if (!pane) throw new Error('이 pane을 찾을 수 없습니다.');
    this.#active?.close();
    let push!: Attachment['push'];
    let close!: Attachment['close'];
    let offset = 0;
    const output = new ReadableStream<{ data: Uint8Array; offset: number }>({
      start: controller => {
        push = data => controller.enqueue({ data, offset: offset += data.byteLength });
        close = () => controller.close();
      },
    });
    const active: Attachment = { pane, push, close: () => {
      if (this.#active !== active) return;
      this.#active = undefined;
      close();
    } };
    this.#active = active;
    push(fixtureBytes());
    push(this.#encoder.encode('\x1b[?7h\x1b[10;1H\x1b[38;2;145;221;203mbeardr›\x1b[0m '));
    return { output: { [Symbol.asyncIterator]: () => output.values({ preventCancel: true }) }, close: active.close };
  }

  write(data: string): void {
    if (!this.#active) return;
    this.#record?.({ kind: 'raw', data });
    // The demo echoes text, not VT reports from the terminal emulator.
    const begin = '\x1b[200~';
    const end = '\x1b[201~';
    const paste = data.startsWith(begin) && data.endsWith(end) ? data.slice(begin.length, -end.length) : undefined;
    if (paste !== undefined || !data.includes('\x1b')) {
      const text = (paste ?? data).replace(/\p{Cc}/gu, char =>
        char === '\r' || char === '\n' ? '\r\n' : char === '\t' ? '    ' : char === '\x7f' ? '\b \b' : '');
      if (text) this.#active.push(this.#encoder.encode(text));
    }
  }

  resize(_cols: number, _rows: number): void {}
  ack(_offset: number): void {}

  async sendKeys(hostId: string, paneId: string, keys: readonly string[]): Promise<void> {
    const active = this.#active;
    if (!active || active.pane.host.id !== hostId || active.pane.paneId !== paneId) {
      throw new Error('선택한 pane에 연결되어 있지 않습니다.');
    }
    this.#record?.({ kind: 'logical', keys: [...keys] });
    active.push(this.#encoder.encode(`\r\n\x1b[38;2;145;221;203mkey›\x1b[0m ${keys.join(' ')}\r\nbeardr› `));
  }

  async readKeybindings(hostId: string, path = '~/.pi/agent/keybindings.json'): Promise<string | null> {
    return path === '~/.pi/agent/keybindings.json' && Object.hasOwn(bindings, hostId) ? JSON.stringify(bindings[hostId]) : null;
  }
}
