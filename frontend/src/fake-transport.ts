import fixture from '../fixtures/herdr-0.9.5.json' with { type: 'json' };
import { orderedInput, type HostInfo, type HostPlatform, type HostStatus, type PaneGroup, type PaneInfo, type WorkspaceInfo,
  type Stream, type StreamEnd, type Transport } from './transport.ts';

const id = (value: string, label = value, number?: number) => ({ id: value, label, ...(number ? { number } : {}) });
const demoHost = (value: string, platform: HostPlatform = 'linux'): HostInfo => ({ ...id(value), platform });
const host: HostInfo = { id: 'local', label: 'lab', platform: 'linux' };
const work: WorkspaceInfo = { ...id('beardr', 'beardr', 1), agentStatus: 'working', repoName: 'beardr' };
const keys: WorkspaceInfo = { ...id('bindings', '키 설정', 2), agentStatus: 'idle' };
const tab = id('dev', '개발', 1);
const agents = id('agents', '2', 2);
const piTab = id('pi', '1', 1);
type Extra = Pick<PaneInfo, 'agentStatus' | 'stateChangeSeq' | 'summary' | 'color'>;
const pane = (h: HostInfo, key: string, label: string, agent?: string, area = work, group: PaneGroup = tab,
  extra: Extra = {}): PaneInfo =>
  ({ host: h, workspace: area, tab: group, paneId: key, terminalId: `vt-${key}`, label, agent,
    agentName: agent ? label : undefined, ...extra });
const panes = [
  pane(host, 'p1', '🟧 [메인] orange-beaver', 'pi', work, tab,
    { agentStatus: 'working', stateChangeSeq: 8, summary: '상단 바와 pane 목록을 herdr 사이드바처럼 다시 그리는 중', color: 'orange' }),
  pane(host, 'p2', '셸'),
  pane(host, 'p3', 'Claude Code', 'claude', work, agents,
    { agentStatus: 'done', stateChangeSeq: 6, summary: '시험 47개 통과', color: 'blue' }),
  pane(host, 'p4', 'Codex', 'codex', work, agents,
    { agentStatus: 'blocked', stateChangeSeq: 7, summary: '명령 실행 승인을 기다립니다', color: 'green' }),
  pane(demoHost('review', 'macos'), 'p1', 'pi · 키 변경', 'pi', keys, piTab, { agentStatus: 'idle', summary: '키 설정을 바꾼 호스트' }),
  pane(demoHost('quiet'), 'p1', 'pi · 빈 목록', 'pi', keys, piTab, { agentStatus: 'idle' }),
  pane(demoHost('wsl', 'wsl'), 'p1', 'pi · WSL', 'pi', keys, piTab, { agentStatus: 'working', summary: 'WSL 기본 키로 응답 생성 중' }),
];
const bindings: Record<string, unknown> = {
  review: { 'app.thinking.cycle': ['ctrl+shift+x', 'shift+tab'] },
  quiet: { 'app.thinking.cycle': [] },
};

export function fixtureBytes(): Uint8Array {
  return Uint8Array.from(atob(fixture.attachBase64), char => char.charCodeAt(0));
}

export type DemoInput = { kind: 'raw'; data: string } | { kind: 'logical'; keys: readonly string[] };

export class FakeTransport implements Transport {
  #active = new Map<PaneInfo, (reason: StreamEnd) => void>();
  #encoder = new TextEncoder();
  #record?: (input: DemoInput) => void | Promise<void>;
  constructor(record?: (input: DemoInput) => void | Promise<void>) { this.#record = record; }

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
