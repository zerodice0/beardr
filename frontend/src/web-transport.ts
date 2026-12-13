import { isUnsupportedVideoAttachment, isVideoAttachment } from './attachment-media.ts';
import { graphicsWindowCapability, graphicsZlibCapability } from './terminal-graphics.ts';
import { type CloseTarget, type HostStatus, type OutputChunk, type OutputSearchResult, type PaneCatalog, type PaneInfo, type Stream, type StreamEnd, type TerminalScroll, type Transport } from './transport.ts';

export const MAX_IMAGE_BYTES = 32 * 1024 * 1024;
export const MAX_VIDEO_BYTES = 200 * 1024 * 1024;

const errorText: Record<string, string> = {
  invalid_command: '잘못된 herdr 명령입니다.',
  command_target_not_found: '대상 패널을 찾을 수 없습니다.',
  command_target_changed: '대상 패널이 바뀌었습니다. 목록을 확인하세요.',
  command_snapshot_failed: '패널 상태를 확인하지 못해 명령을 보내지 않았습니다.',
  herdr_command_unsupported: '이 머신의 herdr가 이 명령을 지원하지 않아 아무것도 실행하지 않았습니다. herdr를 업데이트하세요.',
  herdr_command_failed: '명령 결과를 확인하지 못했습니다. 다시 실행하기 전에 패널 목록을 확인하세요.',
  image_too_large: '이미지는 32 MiB까지 첨부할 수 있습니다.',
  invalid_image_format: 'PNG, JPEG, GIF, WebP만 이미지로 첨부할 수 있습니다.',
  video_too_large: '영상은 200 MiB까지 첨부할 수 있습니다.',
  invalid_video_format: 'MP4, MOV, WebM만 영상으로 첨부할 수 있습니다.',
  image_storage_failed: '호스트에서 첨부 파일을 저장할 수 없습니다.',
  image_input_failed: '첨부 파일 경로를 입력하지 못했습니다. 자동으로 다시 보내지 않았습니다.',
  image_pane_not_found: '파일을 첨부할 pane을 찾을 수 없습니다. pane 목록을 새로고침하세요.',
  image_prefix_pending: 'attach 접두키(Ctrl+B) 입력을 마친 뒤 파일을 첨부하세요.',
  image_upload_busy: '다른 파일을 올리는 중입니다. 잠시 뒤 다시 시도하세요.',
  image_upload_timeout: '파일을 올리는 데 시간이 너무 오래 걸렸습니다.',
  image_upload_failed: '첨부 파일의 데이터를 받지 못했습니다.',
  remote_image_storage_failed: '원격 pane의 작업 폴더에 첨부 파일을 저장하지 못했습니다. 경로와 쓰기 권한을 확인하세요.',
  remote_image_python_missing: '원격 머신에서 Python 3을 실행할 수 없어 첨부 파일을 저장하지 못했습니다.',
  attach_busy: '다른 클라이언트가 이 pane에 연결되어 있습니다.',
  input_too_large: '입력이 너무 큽니다. 더 작은 단위로 나눠 보내세요.',
  identity_rate_limited: '게이트웨이에 요청이 몰렸습니다. 잠시 뒤 다시 시도하세요.',
  pi_reply_not_found: '마지막 답변의 시작을 찾지 못했습니다.',
  input_failed: '호스트에서 입력을 처리하지 못했습니다.',
  pane_send_failed: 'herdr가 입력을 받지 못했습니다. 자동으로 다시 보내지 않았습니다.',
  pane_not_found: '연결한 pane을 찾지 못해 스트림을 닫았습니다. pane 목록을 새로고침하세요.',
  input_not_ready: '호스트가 아직 입력을 받을 수 없습니다.',
  input_queue_full: '입력 대기열이 가득 찼습니다.',
  input_discarded: '대기하던 입력을 폐기했습니다.',
  input_result_unknown: '연결이 끊겨 입력 결과를 확인하지 못했습니다. 자동으로 다시 보내지 않았습니다.',
  input_window_full: '게이트웨이가 한꺼번에 처리할 수 있는 입력 한도를 넘었습니다.',
  input_sequence: '게이트웨이와 입력 순서가 맞지 않습니다.',
  unknown_host: '이 머신은 더 이상 공유되지 않습니다.',
  machine_unavailable: '저장 머신에 연결할 수 없습니다.',
  machine_auth_required: '호스트에서 저장 머신의 SSH 인증을 확인하세요.',
  machine_host_key_error: '호스트에서 저장 머신의 SSH 호스트 키를 확인하세요.',
  machine_ssh_unsupported: '게이트웨이에 OpenSSH 8.7 이상이 필요합니다.',
  machine_herdr_missing: '저장 머신에서 herdr 실행 파일을 찾을 수 없습니다.',
  machine_target_changed: '저장 머신의 SSH 대상이 바뀌었습니다. 게이트웨이 관리자에게 확인하세요.',
  machine_session_refused: 'SSH 서버가 새 세션을 거부했습니다. 세션 한도를 확인하세요.',
  machine_incompatible: '저장 머신의 herdr 버전 또는 설정이 호환되지 않습니다.',
  remote_keybindings_unsupported: '저장 머신의 키 설정 파일은 읽을 수 없습니다.',
  invalid_search: '검색어를 확인하세요. 1~200자, 제어 문자 없이 입력해야 합니다.',
  search_pane_not_found: '검색하려는 pane이 사라졌습니다. 목록을 다시 확인하세요.',
  search_failed: 'herdr에서 출력을 읽지 못했습니다. 잠시 뒤 다시 시도하세요.',
  invalid_close_target: '닫을 대상을 확인하지 못했습니다.',
  close_target_not_found: '닫으려는 pane 또는 탭이 이미 사라졌습니다.',
  close_target_changed: '확인한 대상이 바뀌었습니다. 목록에서 다시 확인하세요.',
  close_requires_herdr: '이 작업은 다른 worktree도 닫을 수 있습니다. herdr에서 직접 닫으세요.',
  close_confirmation_required: 'herdr에서 추가 확인을 요구합니다. PC의 herdr에서 직접 확인하세요.',
  close_snapshot_failed: 'herdr 목록을 읽지 못해 닫기 요청을 보내지 않았습니다.',
  herdr_close_failed: 'herdr에서 닫혔는지 확인하지 못했습니다. 목록을 확인하세요.',
  unauthenticated: '이 기기를 다시 페어링하세요.',
  owner_required: '이 기기에서 관리하려면 호스트에서 관리자 표시를 붙이세요.',
};

export class GatewayError extends Error {
  readonly code: string;
  readonly status?: number;
  readonly attemptsRemaining?: number;
  readonly retryAfter?: number;

  constructor(code: string, status?: number, attemptsRemaining?: number, retryAfter?: number, reason?: unknown) {
    super(code === 'image_upload_timeout' && reason === 'low_upload_rate'
      ? '연결이 너무 느려 영상 업로드를 중단했습니다. 더 빠른 네트워크에서 다시 시도하세요.'
      : Object.hasOwn(errorText, code) ? errorText[code] : status
        ? `게이트웨이 요청에 실패했습니다. (${status})` : '게이트웨이 연결에 실패했습니다.');
    this.code = code;
    this.status = status;
    this.attemptsRemaining = attemptsRemaining;
    this.retryAfter = retryAfter;
  }
}

export function isAccessDenied(error: unknown): boolean {
  return error instanceof GatewayError && (error.status === 401 || error.status === 403);
}

function rejectedWrite({ code, status }: GatewayError, path: 'herdr/command' | 'close'): boolean {
  // A proxy can fail after forwarding the POST. Only trust explicit rejections
  // and the gateway's known pre-execution failures.
  if (status === 408) return code === 'request_body_timeout';
  if (status !== 502) return status !== undefined && status >= 400 && status < 500;
  if (code.startsWith('machine_') && Object.hasOwn(errorText, code)) return true;
  return path === 'close' ? code === 'close_snapshot_failed'
    : code === 'command_snapshot_failed' || code === 'herdr_command_unsupported';
}

function validSearchResult(result: unknown): result is OutputSearchResult {
  const value = result as OutputSearchResult | undefined;
  const count = (n: unknown) => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0;
  return !!value && (value.source === 'scrollback' || value.source === 'viewport') && Array.isArray(value.matches) &&
    value.matches.every(match => count(match?.row) && typeof match.text === 'string' &&
      (value.source === 'viewport' || (count(match.fromBottom) && count(match.offsetFromBottom)))) &&
    count(value.total) && count(value.searchedRows) && typeof value.complete === 'boolean' && count(value.maxRows) &&
    !!value.scroll && count(value.scroll.offsetFromBottom) && count(value.scroll.maxOffsetFromBottom) && count(value.scroll.viewportRows);
}

function jsonPost(body: object): RequestInit {
  return { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
}

function retrySeconds(header: string | null): number | undefined {
  const value = Number(header);
  if (Number.isFinite(value)) return value > 0 ? value : undefined;
  const seconds = header && Math.ceil((Date.parse(header) - Date.now()) / 1000);
  return seconds && seconds > 0 ? seconds : undefined;
}

export async function apiRequest(path: string, init?: RequestInit): Promise<Response> {
  const response = await fetch(`/api/${path}`, { ...init, credentials: 'same-origin', cache: 'no-store' });
  if (!response.ok) {
    const { error } = await response.json().catch(() => ({})) ?? {};
    const attempts: unknown = error?.attemptsRemaining;
    throw new GatewayError(typeof error?.code === 'string' ? error.code : 'error', response.status,
      typeof attempts === 'number' && Number.isInteger(attempts) && attempts >= 0 && attempts <= 5 ? attempts : undefined,
      retrySeconds(response.headers.get('Retry-After')));
  }
  return response;
}

// Retry only selected GETs rejected before identity lookup. Never shorten a
// server-requested pause to fit the budget, or apply this to writes or polling.
export async function retryIdentityRead<T>(read: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  let remaining = 3000;
  for (let attempt = 0; ; attempt++) {
    signal?.throwIfAborted();
    try { return await read(); }
    catch (error) {
      if (attempt >= 2 || !(error instanceof GatewayError) || error.status !== 429 || error.code !== 'identity_rate_limited') throw error;
      const delay = Math.max(1, error.retryAfter ?? 1) * 1000;
      if (delay > remaining) throw error;
      remaining -= delay;
      signal?.throwIfAborted();
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          signal?.removeEventListener('abort', abort);
          resolve();
        }, delay);
        function abort() {
          clearTimeout(timer);
          reject(signal?.reason);
        }
        signal?.addEventListener('abort', abort, { once: true });
      });
    }
  }
}

export function validateAttachment(file: File): 'image' | 'video' {
  if (isUnsupportedVideoAttachment(file)) throw new GatewayError('invalid_video_format');
  const video = isVideoAttachment(file);
  if (file.size > (video ? MAX_VIDEO_BYTES : MAX_IMAGE_BYTES)) {
    throw new GatewayError(video ? 'video_too_large' : 'image_too_large');
  }
  return video ? 'video' : 'image';
}

export function uploadAttachment(query: URLSearchParams, token: string, file: File, signal: AbortSignal,
  onProgress?: (loaded: number, total: number) => void): Promise<{ usedFallback: boolean }> {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    if (validateAttachment(file) === 'video') query.set('kind', 'video');
    const xhr = new XMLHttpRequest();
    xhr.open('POST', `/api/pane/image?${query}`);
    xhr.responseType = 'json';
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.setRequestHeader('X-Beardr-Image-Token', token);
    const abort = () => xhr.abort();
    signal.addEventListener('abort', abort, { once: true });
    xhr.addEventListener('loadend', () => signal.removeEventListener('abort', abort), { once: true });
    xhr.upload.addEventListener('progress', event => onProgress?.(event.loaded, file.size));
    xhr.upload.addEventListener('load', () => onProgress?.(file.size, file.size));
    xhr.addEventListener('load', () => {
      const result = xhr.response;
      if (xhr.status >= 200 && xhr.status < 300 && typeof result?.usedFallback === 'boolean') {
        resolve({ usedFallback: result.usedFallback });
      } else {
        const code = result?.error?.code ?? result?.code;
        reject(new GatewayError(typeof code === 'string' ? code : 'error', xhr.status, undefined,
          retrySeconds(xhr.getResponseHeader('Retry-After')), result?.error?.reason));
      }
    });
    xhr.addEventListener('abort', () => reject(signal.reason ?? new DOMException('Upload aborted', 'AbortError')));
    xhr.addEventListener('error', () => reject(new GatewayError('image_upload_failed')));
    try { xhr.send(file); } catch (error) {
      signal.removeEventListener('abort', abort);
      reject(error);
    }
  });
}

type CheckAccess = () => Promise<boolean>;

// Startup needs a pane list. During refresh, missing panes mean keep the old
// rows, but never treat them as fresh for command navigation or restoration.
export function readPaneCatalog(transport: Transport, checkAccess?: CheckAccess): Promise<{ panes: PaneInfo[]; hosts?: HostStatus[] }>;
export function readPaneCatalog(transport: Transport, checkAccess: CheckAccess | undefined, refresh: true): Promise<Partial<PaneCatalog>>;
export async function readPaneCatalog(transport: Transport, checkAccess?: CheckAccess, refresh = false): Promise<Partial<PaneCatalog>> {
  const read = <T>(get: () => Promise<T>) => refresh ? get() : retryIdentityRead(get);
  if (transport.listCatalog) {
    try { return await read(() => transport.listCatalog!()); }
    catch (error) {
      if (!(error instanceof GatewayError && error.status === 404 && error.code === 'unknown_endpoint')) {
        if (refresh) return {};
        throw error;
      }
      // A rollback can happen after negotiation. Probe once, then use the
      // legacy endpoints for this read even if the session still advertises it.
      if (await checkAccess?.().catch(error => !isAccessDenied(error)) === false) {
        if (refresh) return {};
        throw error;
      }
    }
  }
  const panes = await read(() => transport.listPanes()).catch(error => {
    if (error instanceof GatewayError && error.code === 'herdr_unavailable') return [];
    if (!refresh) throw error;
    return undefined;
  });
  // The legacy host status reflects the result of the preceding pane lookup.
  const hosts = transport.listHosts ? await read(() => transport.listHosts!()).catch(error => {
    if (!refresh && isAccessDenied(error)) throw error;
    return undefined;
  }) : undefined;
  return { panes, hosts };
}

export class WebSocketTransport implements Transport {
  private supportsFocus = false;
  private supportsInputPipeline = false;
  private supportsBinaryOutput = false;
  supportsGraphicsZlib = false;
  supportsGraphicsWindow = false;
  listCatalog?: Transport['listCatalog'];
  onHerdrNotFound?: Transport['onHerdrNotFound'];
  onAccessChanged?: Transport['onAccessChanged'];
  onAccessDenied?: Transport['onAccessDenied'];
  private accessKey?: string;
  supportsPiReply = false;
  herdrCommand?: Transport['herdrCommand'];
  readHerdrKeys?: Transport['readHerdrKeys'];
  readPanePreview?: Transport['readPanePreview'];
  closeTarget?: (target: CloseTarget) => Promise<void>;
  closePrograms?: (target: CloseTarget) => Promise<Record<string, string>>;
  searchOutput?: Transport['searchOutput'];

  constructor(capabilities?: readonly string[], identity?: string) {
    this.updateCapabilities(capabilities, identity);
  }

  private async request(path: string, init?: RequestInit) {
    const access = this.accessKey;
    try { return await apiRequest(path, init); }
    catch (error) {
      if (!(error instanceof GatewayError) || access !== this.accessKey) throw error;
      // A 403 can reject just the requested pi bindings path, not the session.
      if (error.status === 401 || (error.status === 403 && error.code === 'invalid_origin')) this.onAccessDenied?.();
      // A 404 may also mean a missing target. Preserve the original failure and never replay a write.
      if ((error.status === 404 && path.startsWith('herdr/')) || (error.status === 405 && path === 'herdr/command')) {
        await this.onHerdrNotFound?.().catch(() => {});
      }
      throw error;
    }
  }

  updateCapabilities(capabilities?: readonly string[], identity?: string) {
    const key = JSON.stringify([identity, Array.isArray(capabilities) ? [...capabilities].sort() : []]);
    if (this.accessKey === key) return;
    this.accessKey = key;
    this.listCatalog = Array.isArray(capabilities) && capabilities.includes('pane-catalog') ? async () => {
      const result = await (await this.request('catalog')).json();
      if (!Array.isArray(result?.panes) || !Array.isArray(result?.hosts)) throw new GatewayError('error');
      return result;
    } : undefined;
    this.supportsPiReply = Array.isArray(capabilities) && capabilities.includes('pi-reply');
    this.supportsFocus = Array.isArray(capabilities) && capabilities.includes('attach-focus');
    this.supportsInputPipeline = Array.isArray(capabilities) && capabilities.includes('input-pipeline');
    this.supportsBinaryOutput = Array.isArray(capabilities) && capabilities.includes('pty-binary');
    this.supportsGraphicsZlib = Array.isArray(capabilities) && capabilities.includes(graphicsZlibCapability);
    this.supportsGraphicsWindow = Array.isArray(capabilities) && capabilities.includes(graphicsWindowCapability);
    this.herdrCommand = Array.isArray(capabilities) && capabilities.includes('herdr-commands') ? async request => {
      const response = await this.write('herdr/command', request);
      const result = await response.json().catch(() => undefined);
      const pane = result?.pane;
      if (pane === null && ((request.command === 'pane-neighbor' && result.reason === 'no_neighbor') ||
        (request.command === 'tab-step' && result.reason === 'single_tab'))) return result;
      if (pane && ['workspaceId', 'tabId', 'paneId', 'terminalId'].every(id => typeof pane[id] === 'string' && pane[id])) return result;
      throw new GatewayError('herdr_command_failed', response.status);
    } : undefined;
    this.readHerdrKeys = Array.isArray(capabilities) && capabilities.includes('herdr-keys') ? async hostId =>
      (await this.request(`herdr/keys?${new URLSearchParams({ hostId })}`, { signal: AbortSignal.timeout(10000) })).json() : undefined;
    this.readPanePreview = Array.isArray(capabilities) && capabilities.includes('pane-preview') ? async target => {
      const query = new URLSearchParams({ hostId: target.hostId, paneId: target.paneId, terminalId: target.terminalId });
      const result = await (await this.request(`pane/preview?${query}`, { signal: AbortSignal.timeout(8000) })).json();
      if (typeof result?.text !== 'string') throw new GatewayError('error');
      return { text: result.text };
    } : undefined;
    this.closeTarget = Array.isArray(capabilities) && capabilities.includes('pane-close') ? async target => {
      await this.write('close', target);
    } : undefined;
    this.closePrograms = this.closeTarget && capabilities?.includes('pane-close-programs') ? async target =>
      (await (await this.request('close/preview', jsonPost(target))).json()).programs : undefined;
    this.searchOutput = Array.isArray(capabilities) && capabilities.includes('output-search') ? async (request, signal) => {
      const timeout = AbortSignal.timeout(15000);
      const result = await (await this.request('pane/search', {
        ...jsonPost(request), signal: signal ? AbortSignal.any([signal, timeout]) : timeout, redirect: 'error',
      })).json().catch(() => undefined);
      if (!validSearchResult(result)) throw new GatewayError('search_failed');
      return result;
    } : undefined;
    this.onAccessChanged?.();
  }

  private async write(path: 'close' | 'herdr/command', body: object) {
    const unknownCode = path === 'close' ? 'herdr_close_failed' : 'herdr_command_failed';
    let response: Response;
    try {
      response = await this.request(path, { ...jsonPost(body), signal: AbortSignal.timeout(15000), redirect: 'error' });
    } catch (error) {
      if (!(error instanceof GatewayError)) throw new GatewayError(unknownCode);
      if (rejectedWrite(error, path)) throw error;
      throw new GatewayError(unknownCode, error.status, undefined, error.retryAfter);
    }
    if (response.status !== (path === 'close' ? 204 : 200)) throw new GatewayError(unknownCode, response.status);
    return response;
  }

  async listPanes(): Promise<PaneInfo[]> { return (await this.request('panes')).json(); }

  async listHosts(): Promise<HostStatus[]> { return (await this.request('hosts')).json(); }

  async readKeybindings(hostId: string, path?: string): Promise<string | null> {
    const query = new URLSearchParams({ hostId });
    if (path !== undefined) query.set('path', path);
    return (await (await this.request(`keybindings?${query}`)).json()).text;
  }

  attach(hostId: string, terminalId: string, cols: number, rows: number, opts: { takeover?: boolean; focus?: false }): Stream {
    const url = new URL('/api/ws', location.href);
    url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
    return webSocketStream(new WebSocket(url), { type: opts.takeover ? 'take-over' : 'attach', hostId, terminalId, cols, rows, focus: opts.focus }, this.supportsFocus, this.supportsInputPipeline, this.supportsBinaryOutput);
  }
}

type Attach = { type: 'attach' | 'take-over'; hostId: string; terminalId: string; cols: number; rows: number; focus?: false };

type Input = { type: 'input'; data: string } | { type: 'send-keys'; keys: string[] } | { type: 'scroll'; scroll: TerminalScroll };
type PendingInput = { id: number; barrier: boolean; expectOffset: boolean; resolve: (offset?: number) => void; reject: (error: unknown) => void };

function dimensions(cols: number, rows: number) {
  const clamp = (value: number, max: number) => Number.isFinite(value) ? Math.min(max, Math.max(1, Math.trunc(value))) : 1;
  return { cols: clamp(cols, 500), rows: clamp(rows, 300) };
}

function endReason(reason: unknown, exitCode?: unknown): StreamEnd | undefined {
  switch (reason) {
    case 'normal': return { kind: 'normal' };
    case 'attach_busy':
    case 'pane_not_found':
    case 'terminal_not_found':
    case 'unauthenticated':
    case 'unknown_host':
    case 'machine_unavailable':
    case 'machine_auth_required':
    case 'machine_host_key_error':
    case 'machine_ssh_unsupported':
    case 'machine_herdr_missing':
    case 'machine_target_changed':
    case 'machine_session_refused':
    case 'machine_incompatible': return { kind: 'error', error: new GatewayError(reason) };
    case 'takeover': return { kind: 'takeover' };
    case 'flow-control': return { kind: 'flow-control', code: 4008 };
    case 'pty-exit': return Number.isInteger(exitCode) ? { kind: 'pty-exit', exitCode: exitCode as number } : { kind: 'pty-exit' };
  }
}

const binaryHeaderBytes = 9;
const binarySnapshotWriter = 1;
const binarySnapshotObserver = 2;
const binaryPtyData = 3;

/**
 * Each socket owns its output offsets and pending inputs; reconnect creates a fresh stream.
 * With `supportsBinaryOutput` the stream asks for binary `snapshot` and `pty-data` messages:
 * `[u8 kind][u64 LE offset][raw bytes]`, kind 1/2 for a writer/observer snapshot and 3 for data.
 * The offset keeps the JSON meaning: the connection-relative cumulative end of this chunk.
 */
export function webSocketStream(socket: WebSocket, { focus, ...attach }: Attach, supportsFocus: boolean, supportsInputPipeline = false,
  supportsBinaryOutput = false): Stream {
  let controller!: ReadableStreamDefaultController<OutputChunk>;
  let reportReady!: (value: boolean) => void;
  let reportEnd!: (reason: StreamEnd) => void;
  const output = new ReadableStream<OutputChunk>({ start: value => { controller = value; } });
  const inputReady = new Promise<boolean>(resolve => { reportReady = resolve; });
  const ended = new Promise<StreamEnd>(resolve => { reportEnd = resolve; });
  let closed = false;
  let ready = false;
  let seenSnapshot = false;
  let receivedOffset = 0;
  let ackOffset = 0;
  let nextId = 0;
  let inputWindow = 1;
  // A resumed attachment can inherit a prefix from a previous writer.
  let prefixMayBePending = true;
  const pending: PendingInput[] = [];
  const queue: { command: Input | 'upload'; start: (barrier: boolean, maySetPrefix: boolean) => void; reject: (error: unknown) => void }[] = [];
  let uploading = false;
  let imageToken: string | undefined;
  const uploads = new AbortController();
  let size = dimensions(attach.cols, attach.rows);
  let pendingFocus = false;
  let attachSent = false;
  const send = (message: object) => socket.send(JSON.stringify(message));
  if (supportsBinaryOutput) socket.binaryType = 'arraybuffer';
  function focusPane() {
    if (closed || !supportsFocus) return;
    pendingFocus = socket.readyState === WebSocket.CONNECTING;
    if (socket.readyState === WebSocket.OPEN) send({ type: 'focus-pane' });
  }

  function finish(reason: StreamEnd, discard = false) {
    if (closed) return;
    closed = true;
    uploads.abort();
    const unresolved = new GatewayError(discard ? 'input_discarded' : 'input_result_unknown');
    pending.splice(0).forEach(job => job.reject(unresolved));
    queue.splice(0).forEach(job => job.reject(new GatewayError('input_discarded')));
    reportReady(false);
    reportEnd(reason);
    controller.close();
  }

  function fail(error: unknown, discard = false) {
    finish({ kind: 'error', error }, discard);
    socket.close();
  }

  socket.addEventListener('open', () => {
    if (closed) return;
    try {
      send({ ...attach, ...size, focus: supportsFocus ? focus : undefined, inputPipeline: supportsInputPipeline || undefined,
        binaryOutput: supportsBinaryOutput || undefined });
      attachSent = true;
      if (pendingFocus) focusPane();
    } catch (error) { fail(error); }
  });
  socket.addEventListener('close', event => {
    const reason = event.code === 4008 ? endReason('flow-control') : event.code === 4009 ? endReason('takeover')
      : event.code === 1000 ? endReason(event.reason === 'pty-exit' ? 'pty-exit' : 'normal') : undefined;
    const detailedError = event.code === 1001 || event.code === 1012 ? undefined : endReason(event.reason);
    finish(reason ?? (detailedError?.kind === 'error' ? detailedError : { kind: 'error', error: new GatewayError('error') }));
  });
  const invalid = () => new Error('게이트웨이가 알 수 없는 메시지를 보냈습니다.');
  function accept(snapshot: boolean, data: Uint8Array, offset: number, role?: 'writer' | 'observer') {
    if (seenSnapshot === snapshot) throw invalid();
    if (!Number.isSafeInteger(offset) || offset !== receivedOffset + data.byteLength) throw invalid();
    seenSnapshot = true;
    receivedOffset = offset;
    const chunk: OutputChunk = { data, offset };
    if (snapshot && role) chunk.snapshotRole = role;
    controller.enqueue(chunk);
  }
  socket.addEventListener('message', event => {
    if (closed) return;
    try {
      if (typeof event.data !== 'string') {
        // Binary output exists only on a connection that asked for it.
        if (!supportsBinaryOutput || !(event.data instanceof ArrayBuffer) || event.data.byteLength < binaryHeaderBytes) throw invalid();
        const view = new DataView(event.data);
        const kind = view.getUint8(0);
        const snapshot = kind === binarySnapshotWriter || kind === binarySnapshotObserver;
        if (!snapshot && kind !== binaryPtyData) throw invalid();
        const offset = view.getBigUint64(1, true);
        if (offset > BigInt(Number.MAX_SAFE_INTEGER)) throw invalid();
        // A view over this message's own buffer; no copy is needed.
        accept(snapshot, new Uint8Array(event.data, binaryHeaderBytes), Number(offset),
          snapshot ? (kind === binarySnapshotWriter ? 'writer' : 'observer') : undefined);
        return;
      }
      const msg = JSON.parse(event.data);
      switch (msg?.type) {
        case 'snapshot':
        case 'pty-data': {
          // After negotiation the gateway must not mix in Base64 output.
          if (supportsBinaryOutput || typeof msg.data !== 'string') throw invalid();
          accept(msg.type === 'snapshot', Uint8Array.from(atob(msg.data), char => char.charCodeAt(0)), msg.offset,
            msg.role === 'writer' || msg.role === 'observer' ? msg.role : undefined);
          break;
        }
        case 'input-ready':
          if (!seenSnapshot) throw invalid();
          if (!ready) {
            if (supportsInputPipeline) {
              if (!Number.isInteger(msg.inputWindow) || msg.inputWindow < 2 || msg.inputWindow > 8) throw invalid();
              inputWindow = msg.inputWindow;
            }
            if (typeof msg.imageToken === 'string' && /^[a-f0-9]{32}$/.test(msg.imageToken)) imageToken = msg.imageToken;
            ready = true;
            send({ type: 'resize', ...size });
            reportReady(true);
          }
          break;
        case 'input-accepted':
        case 'error': {
          if (msg.type === 'error' && msg.id == null) {
            fail(new GatewayError(typeof msg.code === 'string' ? msg.code : 'error'));
            break;
          }
          const error = new GatewayError(typeof msg.code === 'string' ? msg.code : 'error');
          if (msg.type === 'error' && supportsInputPipeline && msg.discardAfter === false) {
            fail(error);
            break;
          }
          const input = pending[0];
          if (!input || msg.id !== input.id) throw invalid();
          const offset = msg.offsetFromBottom;
          if (msg.type === 'input-accepted' && input.expectOffset &&
            (typeof offset !== 'number' || !Number.isSafeInteger(offset) || offset < 0)) throw invalid();
          pending.shift();
          if (msg.type === 'input-accepted') input.resolve(input.expectOffset ? offset as number : undefined);
          else {
            input.reject(error);
            const fatal = error.code === 'pane_not_found' || supportsInputPipeline && msg.discardAfter === true;
            if (fatal) {
              fail(error, supportsInputPipeline);
              break;
            }
            // A failed PTY write or paste need not have consumed the prefix.
            if (input.barrier) prefixMayBePending = true;
          }
          drain();
          break;
        }
        case 'pty-exit': {
          const reason = endReason(msg.reason, msg.exitCode);
          if (!reason) throw invalid();
          finish(reason);
          socket.close();
          break;
        }
        default: throw invalid();
      }
    } catch (error) { fail(error); }
  });

  const canSend = () => ready && !closed && socket.readyState === WebSocket.OPEN;
  function drain() {
    while (canSend() && !uploading && pending.length < inputWindow && !pending.at(-1)?.barrier && queue.length) {
      const { command, start } = queue[0];
      // Isolate possible attach PTY traffic; don't duplicate herdr's escape parser.
      const raw = command !== 'upload' && command.type === 'input' ? command.data : '';
      const maySetPrefix = raw.includes('\x02') || raw.includes('\x1b');
      const barrier = command === 'upload' || supportsInputPipeline && (maySetPrefix ||
        (raw !== '' && prefixMayBePending) || (command.type === 'scroll' && command.scroll.action === 'wheel'));
      if (barrier && pending.length) return;
      queue.shift();
      start(barrier, maySetPrefix);
    }
  }

  function enqueue<T>(command: Input | 'upload', start: (resolve: (value: T) => void, reject: (error: unknown) => void,
    barrier: boolean, maySetPrefix: boolean) => void): Promise<T> {
    if (!canSend()) return Promise.reject(new GatewayError('input_not_ready'));
    if (queue.length >= 64) return Promise.reject(new GatewayError('input_queue_full'));
    return new Promise<T>((resolve, reject) => {
      queue.push({ command, reject, start: (barrier, maySetPrefix) => start(resolve, reject, barrier, maySetPrefix) });
      drain();
    });
  }
  const encoder = new TextEncoder();
  const input = (data: Input) => enqueue<number | undefined>(data, (resolve, reject, barrier, maySetPrefix) => {
    const id = (nextId + 1) >>> 0;
    const frame = JSON.stringify({ ...data, id });
    // Count the JSON envelope, escapes and UTF-8, not UTF-16 code units.
    if (encoder.encode(frame).byteLength > 256 * 1024) {
      reject(new GatewayError('input_too_large'));
      return;
    }
    if ((data.type === 'input' && data.data !== '') || (data.type === 'scroll' && data.scroll.action === 'wheel')) {
      prefixMayBePending = maySetPrefix;
    }
    nextId = id;
    pending.push({ id, barrier, resolve, reject, expectOffset: data.type === 'scroll' && data.scroll.action !== 'wheel' });
    try { socket.send(frame); } catch (error) { fail(error); }
  });

  return {
    output: {
      async *[Symbol.asyncIterator]() {
        const reader = output.getReader();
        try {
          for (;;) {
            const { done, value } = await reader.read();
            if (done) return;
            yield value;
          }
        } finally { reader.releaseLock(); }
      },
    },
    inputReady, ended, focusPane,
    get pendingInitialFocus() { return !attachSent && attach.type === 'attach' && (focus !== false || pendingFocus); },
    write: data => input({ type: 'input', data }).then(() => {}),
    sendKeys: keys => input({ type: 'send-keys', keys: [...keys] }).then(() => {}),
    scroll: scroll => input({ type: 'scroll', scroll }),
    attachImage: (file, onProgress) => enqueue('upload', (resolve, reject) => {
      if (!imageToken) { reject(new GatewayError('input_not_ready')); return; }
      uploading = true;
      const query = new URLSearchParams({ hostId: attach.hostId, terminalId: attach.terminalId });
      Promise.resolve(uploadAttachment(query, imageToken, file, uploads.signal, onProgress))
        .then(resolve, reject).finally(() => { uploading = false; drain(); });
    }),
    resize(cols, rows) {
      const next = dimensions(cols, rows);
      if (closed || (size.cols === next.cols && size.rows === next.rows)) return;
      size = next;
      if (ready && socket.readyState === WebSocket.OPEN) {
        try { send({ type: 'resize', ...size }); } catch (error) { fail(error); }
      }
    },
    ack(offset) {
      if (closed || socket.readyState !== WebSocket.OPEN || !Number.isSafeInteger(offset) ||
        offset <= ackOffset || offset > receivedOffset) return;
      try {
        send({ type: 'pty-ack', offset });
        ackOffset = offset;
      } catch (error) { fail(error); }
    },
    close() {
      if (closed) return;
      finish({ kind: 'normal' });
      try { if (socket.readyState === WebSocket.OPEN) send({ type: 'detach' }); }
      finally { socket.close(); }
    },
  };
}
