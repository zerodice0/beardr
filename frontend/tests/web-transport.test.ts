import { currentAccess } from '../src/web-access.ts';
import { isTransientEnd } from '../src/reconnect.ts';
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { fitsPaste, needsPasteConfirmation, sanitizePaste } from '../src/terminal-paste.ts';
import { GatewayError, readPaneCatalog, WebSocketTransport, webSocketStream } from '../src/web-transport.ts';

const limited = (delay = '1') => Response.json({ error: { code: 'identity_rate_limited' } },
  { status: 429, headers: { 'Retry-After': delay } });

test('startup retries only the identity-limited GET and observes Retry-After', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    assert.equal(init.method ?? 'GET', 'GET');
    calls.push(url);
    if (calls.length % 2) return limited(url === '/api/session' ? '2' : '1');
    if (url === '/api/session') return Response.json({ role: 'owner' });
    return Response.json(url === '/api/catalog' ? { panes: [], hosts: [] } : []);
  });
  const access = currentAccess();
  await setImmediate();
  t.mock.timers.tick(1999);
  assert.deepEqual(calls, ['/api/session']);
  t.mock.timers.tick(1);
  assert.deepEqual(await access, { role: 'owner' });
  const catalog = readPaneCatalog(new WebSocketTransport(['pane-catalog']));
  await setImmediate();
  t.mock.timers.tick(1000);
  assert.deepEqual(await catalog, { panes: [], hosts: [] });
  const legacy = readPaneCatalog(new WebSocketTransport());
  await setImmediate();
  t.mock.timers.tick(1000);
  await setImmediate();
  t.mock.timers.tick(1000);
  assert.deepEqual(await legacy, { panes: [], hosts: [] });
  assert.deepEqual(calls, ['session', 'catalog', 'panes', 'hosts'].flatMap(path => [`/api/${path}`, `/api/${path}`]));
});

test('persistent limits are bounded; polls, other errors and a long Retry-After do not spin', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let calls = 0;
  let reply = () => limited();
  t.mock.method(globalThis, 'fetch', async () => { calls++; return reply(); });
  const failed = assert.rejects(currentAccess(), { status: 429, code: 'identity_rate_limited' });
  for (let i = 0; i < 2; i++) { await setImmediate(); t.mock.timers.tick(1000); }
  await failed;
  assert.equal(calls, 3);
  assert.deepEqual(await readPaneCatalog(new WebSocketTransport(['pane-catalog']), undefined, true), {});
  reply = () => limited('60');
  await assert.rejects(currentAccess(), { retryAfter: 60 });
  reply = () => Response.json({ error: { code: 'different_limit' } }, { status: 429 });
  await assert.rejects(currentAccess(), { code: 'different_limit' });
  reply = () => new Response(null, { status: 401 });
  assert.equal(await currentAccess(), null);
  reply = () => new Response(null, { status: 403 });
  await assert.rejects(currentAccess(), { status: 403 });
  assert.equal(calls, 8);
});

test('aborting a session probe cancels its queued identity retry', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const fetch = t.mock.method(globalThis, 'fetch', async () => limited());
  const controller = new AbortController();
  const access = currentAccess(controller.signal);
  await setImmediate();
  controller.abort();
  await assert.rejects(access, { name: 'AbortError' });
  t.mock.timers.tick(3000);
  assert.equal(fetch.mock.callCount(), 1);
});

test('pane-catalog reads both arrays in one GET, including local failure with or without remote panes', async t => {
  const calls: string[] = [];
  const hosts = [{ id: 'local', status: 'local_unavailable' }];
  const panes: { paneId: string }[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    calls.push(`${init.method ?? 'GET'} ${url}`);
    return Response.json({ panes, hosts });
  });
  const transport = new WebSocketTransport(['pane-catalog']);
  assert.deepEqual(await readPaneCatalog(transport), { panes, hosts });
  hosts.push({ id: 'remote', status: 'connected' });
  panes.push({ paneId: 'remote-pane' });
  assert.deepEqual(await readPaneCatalog(transport, undefined, true), { panes, hosts });
  assert.deepEqual(calls, ['GET /api/catalog', 'GET /api/catalog']);
});

test('legacy sessions read panes before hosts and tolerate independent failures', async t => {
  const transport = new WebSocketTransport();
  assert.equal(transport.listCatalog, undefined);
  const calls: string[] = [];
  let code = 'herdr_unavailable';
  let failHosts = false;
  const hosts = [{ id: 'local', status: 'local_unavailable' }];
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    if (url === '/api/hosts') return failHosts ? new Response(null, { status: 502 }) : Response.json(hosts);
    return code ? Response.json({ error: { code } }, { status: 503 }) : Response.json([]);
  });
  assert.deepEqual(await readPaneCatalog(transport), { panes: [], hosts });
  code = 'other_error';
  await assert.rejects(readPaneCatalog(transport), { code });
  assert.deepEqual(await readPaneCatalog(transport, undefined, true), { panes: undefined, hosts });
  code = '';
  failHosts = true;
  assert.deepEqual(await readPaneCatalog(transport), { panes: [], hosts: undefined });
  assert.deepEqual(calls, ['/api/panes', '/api/hosts', '/api/panes', '/api/panes', '/api/hosts', '/api/panes', '/api/hosts']);
});

test('a rolled-back catalog probes the session once, then falls back without retrying catalog', async t => {
  const transport = new WebSocketTransport(['pane-catalog']);
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    if (url === '/api/catalog') return Response.json({ error: { code: 'unknown_endpoint' } }, { status: 404 });
    return Response.json([]);
  });
  const check = async () => { calls.push('check'); transport.updateCapabilities([]); return true; };
  assert.deepEqual(await readPaneCatalog(transport, check), { panes: [], hosts: [] });
  assert.deepEqual(await readPaneCatalog(transport, check, true), { panes: [], hosts: [] });
  assert.deepEqual(calls, ['/api/catalog', 'check', '/api/panes', '/api/hosts', '/api/panes', '/api/hosts']);
  transport.updateCapabilities(['pane-catalog']);
  calls.length = 0;
  const offline = async () => { calls.push('check'); throw new TypeError('offline'); };
  assert.deepEqual(await readPaneCatalog(transport, offline, true), { panes: [], hosts: [] });
  assert.deepEqual(calls, ['/api/catalog', 'check', '/api/panes', '/api/hosts']);
  calls.length = 0;
  const denied = async () => { calls.push('check'); throw new GatewayError('invalid_origin', 403); };
  assert.deepEqual(await readPaneCatalog(transport, denied, true), {});
  assert.deepEqual(calls, ['/api/catalog', 'check']);
});

test('catalog failures reject startup and provide neither fresh panes nor host access on refresh', async t => {
  const transport = new WebSocketTransport(['pane-catalog']);
  const calls: string[] = [];
  let status = 401;
  let denials = 0;
  transport.onAccessDenied = () => { denials++; };
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    return Response.json({ error: { code: 'error' } }, { status });
  });
  const check = async () => { calls.push('check'); return true; };
  await assert.rejects(readPaneCatalog(transport, check), { status });
  for (status of [401, 403, 404, 503, 200]) assert.deepEqual(await readPaneCatalog(transport, check, true), {});
  assert.equal(denials, 2, 'Only the two 401s signal lost access; an unspecified 403 is not enough');
  assert.deepEqual(calls, Array(6).fill('/api/catalog'));
});

const closePane = { kind: 'pane', hostId: 'local', paneId: 'p', terminalId: 'a' } as const;
const newTab = { command: 'new-tab', hostId: 'local', paneId: 'p', terminalId: 'a', workspaceId: 'w' } as const;

test('only a 204 confirms a close; the program preview still reads JSON', async t => {
  const transport = new WebSocketTransport(['pane-close', 'pane-close-programs']);
  const tab = { kind: 'tab' as const, hostId: 'local', tabId: 't', terminalIds: ['a', 'b'] };
  let status = 204;
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    calls.push(url);
    if (url === '/api/close/preview') return Response.json({ programs: { a: 'bash' } });
    assert.equal(init.method, 'POST');
    assert.equal(init.redirect, 'error');
    assert.deepEqual(JSON.parse(String(init.body)), status === 202 ? tab : closePane);
    return new Response(status === 200 ? '<html>Sign in</html>' : null, { status });
  });
  assert.deepEqual(await transport.closePrograms!(closePane), { a: 'bash' });
  await transport.closeTarget!(closePane);
  for (status of [200, 202]) {
    await assert.rejects(transport.closeTarget!(status === 202 ? tab : closePane), { code: 'herdr_close_failed', status });
  }
  assert.deepEqual(calls, ['/api/close/preview', '/api/close', '/api/close', '/api/close']);
});

test('a command needs both HTTP 200 and a valid result to confirm its outcome', async t => {
  const transport = new WebSocketTransport(['herdr-commands']);
  const pane = { workspaceId: 'w', tabId: 't', paneId: 'p2', terminalId: 'b' };
  let response = Response.json({ pane });
  const fetch = t.mock.method(globalThis, 'fetch', async () => response);
  assert.deepEqual(await transport.herdrCommand!(newTab), { pane });
  response = Response.json({ pane: null, reason: 'single_tab' });
  assert.deepEqual(await transport.herdrCommand!({ ...newTab, command: 'tab-step', delta: 1 }), { pane: null, reason: 'single_tab' });
  response = Response.json({ pane: null, reason: 'no_neighbor' });
  assert.deepEqual(await transport.herdrCommand!({ ...newTab, command: 'pane-neighbor', direction: 'up' }),
    { pane: null, reason: 'no_neighbor' });
  const failures = [Response.json({ pane }, { status: 202 }), new Response('<html>Login</html>'),
    Response.json({ pane: null, reason: 'single_tab' }), Response.json({ pane: { paneId: 'p2' } }),
    Response.json({ error: { code: 'unexpected' } })];
  for (response of failures) {
    await assert.rejects(transport.herdrCommand!(newTab), { code: 'herdr_command_failed', status: response.status });
  }
  assert.equal(fetch.mock.callCount(), failures.length + 3);
});

test('close uses the command deadline and never replays an aborted POST', async t => {
  const transport = new WebSocketTransport(['pane-close']);
  const controller = new AbortController();
  const timeout = t.mock.method(AbortSignal, 'timeout', () => controller.signal);
  const fetch = t.mock.method(globalThis, 'fetch', async (_url: string, init: RequestInit) => {
    controller.abort(new DOMException('Timeout', 'TimeoutError'));
    init.signal?.throwIfAborted();
    return new Response(null, { status: 204 });
  });
  await assert.rejects(transport.closeTarget!(closePane), { code: 'herdr_close_failed' });
  assert.deepEqual(timeout.mock.calls[0].arguments, [15000]);
  assert.equal(fetch.mock.callCount(), 1);
});

test('proxy failures leave close and command outcomes unknown without replaying either POST', async t => {
  const transport = new WebSocketTransport(['pane-close', 'herdr-commands']);
  let response: Response;
  const fetch = t.mock.method(globalThis, 'fetch', async () => response.clone());
  const failures = [new Response('<html>Bad Gateway</html>', { status: 502 }),
    new Response(null, { status: 504 }), Response.json({ error: { code: 'upstream_error' } }, { status: 503 }),
    Response.json({ error: { code: 'machine_unknown' } }, { status: 502 }), new Response(null, { status: 408 })];
  for (response of failures) {
    const { status } = response;
    await assert.rejects(transport.closeTarget!(closePane), { code: 'herdr_close_failed', status, message: /닫혔는지 확인하지 못했습니다.*목록/ });
    await assert.rejects(transport.herdrCommand!(newTab), { code: 'herdr_command_failed', status, message: /명령 결과를 확인하지 못했습니다.*목록/ });
  }
  assert.equal(fetch.mock.callCount(), failures.length * 2);
});

test('explicit refusals, lost access and machine failures survive write error handling', async t => {
  const transport = new WebSocketTransport(['pane-close', 'herdr-commands']);
  let denials = 0;
  transport.onAccessDenied = () => { denials++; };
  let error: { status: number; code: string };
  t.mock.method(globalThis, 'fetch', async () => Response.json({ error: { code: error.code } }, { status: error.status }));
  for (error of [{ status: 401, code: 'unauthenticated' }, { status: 403, code: 'invalid_origin' },
    { status: 502, code: 'machine_host_key_error' }, { status: 404, code: 'unknown_host' },
    { status: 408, code: 'request_body_timeout' }, { status: 429, code: 'identity_rate_limited' }]) {
    await assert.rejects(transport.closeTarget!(closePane), error);
    await assert.rejects(transport.herdrCommand!(newTab), error);
  }
  assert.equal(denials, 4);
  for (error of [{ status: 409, code: 'close_target_changed' }, { status: 502, code: 'close_snapshot_failed' }]) {
    await assert.rejects(transport.closeTarget!(closePane), error);
  }
  error = { status: 502, code: 'command_snapshot_failed' };
  await assert.rejects(transport.herdrCommand!(newTab), error);
});

class TestSocket extends EventTarget {
  readyState = WebSocket.CONNECTING as number;
  binaryType: BinaryType = 'blob';
  sent: Array<Record<string, unknown>> = [];
  send(data: string) { this.sent.push(JSON.parse(data)); }
  open() { this.readyState = WebSocket.OPEN; this.dispatchEvent(new Event('open')); }
  close() { this.disconnect(1000); }
  disconnect(code: number, reason = '') {
    this.readyState = WebSocket.CLOSED;
    this.dispatchEvent(Object.assign(new Event('close'), { code, reason }));
  }
  receive(data: object) { this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify(data) })); }
  receiveRaw(data: unknown) { this.dispatchEvent(new MessageEvent('message', { data })); }
}
function attach(type: 'attach' | 'take-over' = 'attach', focus?: false, supportsFocus = true, supportsInputPipeline = false,
  supportsBinaryOutput = false) {
  const socket = new TestSocket();
  const stream = webSocketStream(socket as unknown as WebSocket,
    { type, hostId: 'local', terminalId: 'term-1', cols: 80, rows: 24, focus }, supportsFocus, supportsInputPipeline, supportsBinaryOutput);
  return { socket, stream };
}

/** `[u8 kind][u64 LE offset][bytes]`, the negotiated binary output frame. */
function binaryFrame(kind: number, offset: bigint | number, bytes: ArrayLike<number> = []) {
  const buffer = new ArrayBuffer(9 + bytes.length);
  const view = new DataView(buffer);
  view.setUint8(0, kind);
  view.setBigUint64(1, BigInt(offset), true);
  new Uint8Array(buffer, 9).set(bytes);
  return buffer;
}

const snapshot = { type: 'snapshot', data: btoa('abc'), offset: 3, role: 'writer' };
const ready = { type: 'input-ready' };

test('attachment waits for input-ready; raw and logical input share a host-confirmed FIFO', async () => {
  const { socket, stream } = attach();
  await assert.rejects(stream.write('blocked'));
  stream.resize(90, 28);
  socket.open();
  assert.deepEqual(socket.sent[0], { type: 'attach', hostId: 'local', terminalId: 'term-1', cols: 90, rows: 28 });
  socket.receive(snapshot);
  await assert.rejects(stream.sendKeys(['enter']));
  socket.receive(ready);
  assert.equal(await stream.inputReady, true);
  let accepted = false;
  const raw = stream.write('한글').then(() => { accepted = true; });
  const keys = stream.sendKeys(['shift+enter']);
  const rejected = assert.rejects(keys, (error: unknown) => error instanceof GatewayError && error.code === 'pane_send_failed');
  const next = stream.write('next');
  await setImmediate();
  assert.equal(accepted, false);
  assert.deepEqual(socket.sent.at(-1), { type: 'input', data: '한글', id: 1 });
  socket.receive({ type: 'input-accepted', id: 1 });
  await raw;
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'send-keys', keys: ['shift+enter'], id: 2 });
  socket.receive({ type: 'error', code: 'pane_send_failed', id: 2 });
  await rejected;
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'input', data: 'next', id: 3 });
  socket.receive({ type: 'input-accepted', id: 3 });
  await next;
  stream.close();
  assert.deepEqual(await stream.ended, { kind: 'normal' });
});

test('pipelined input rejects only the failed frame and drains the window in order', async () => {
  const { socket, stream } = attach('attach', undefined, true, true);
  socket.open();
  assert.equal(socket.sent[0].inputPipeline, true);
  socket.receive(snapshot);
  socket.receive({ ...ready, inputWindow: 3 });
  const startup = stream.write('first');
  socket.receive({ type: 'input-accepted', id: 1 });
  await startup;
  const first = stream.write('한');
  const second = stream.write('글');
  const keys = stream.sendKeys(['ctrl+c', 'alt+x']);
  const errorCode = (code: string) => (error: unknown) => error instanceof GatewayError && error.code === code;
  const rejected = assert.rejects(keys, errorCode('pane_send_failed'));
  const later = stream.write('later');
  const paste = stream.write('\x1b[200~내용\x1b[201~');
  assert.deepEqual(socket.sent.slice(3), [
    { type: 'input', id: 2, data: '한' }, { type: 'input', id: 3, data: '글' },
    { type: 'send-keys', id: 4, keys: ['ctrl+c', 'alt+x'] },
  ]);
  socket.receive({ type: 'input-accepted', id: 2 });
  assert.deepEqual(socket.sent.at(-1), { type: 'input', id: 5, data: 'later' });
  socket.receive({ type: 'input-accepted', id: 3 });
  assert.equal(socket.sent.at(-1)?.id, 5);
  socket.receive({ type: 'error', id: 4, code: 'pane_send_failed' });
  assert.equal(socket.sent.at(-1)?.id, 5);
  socket.receive({ type: 'input-accepted', id: 5 });
  assert.deepEqual(socket.sent.at(-1), { type: 'input', id: 6, data: '\x1b[200~내용\x1b[201~' });
  socket.receive({ type: 'input-accepted', id: 6 });
  await Promise.all([first, second, rejected, later, paste]);
  const stillOpen = stream.write('still open');
  assert.deepEqual(socket.sent.at(-1), { type: 'input', id: 7, data: 'still open' });
  socket.receive({ type: 'input-accepted', id: 7 });
  await stillOpen;
  stream.close();
  assert.equal((await stream.ended).kind, 'normal');

  const next = attach('attach', undefined, true, true);
  next.socket.open();
  next.socket.receive(snapshot);
  next.socket.receive({ ...ready, inputWindow: 2 });
  const input = next.stream.write('new connection');
  assert.deepEqual(next.socket.sent.at(-1), { type: 'input', id: 1, data: 'new connection' });
  next.socket.receive({ type: 'input-accepted', id: 1 });
  await input;
  next.stream.close();
});

test('possible attach PTY input waits for results on both sides even on failure', async () => {
  const { socket, stream } = attach('take-over', undefined, true, true);
  socket.open();
  socket.receive(snapshot);
  socket.receive({ ...ready, inputWindow: 8 });
  const wheel = { action: 'wheel', steps: 1, column: 0, row: 0, modifiers: 0 } as const;
  const writes = [stream.write('first'), stream.write('\x02'), stream.write('f'), stream.write('after prefix'),
    stream.scroll!(wheel), stream.write('after wheel'), stream.write('plain'), stream.write('\x1b[5~'), stream.write('after PgUp')];
  const rejected = [writes[0], writes[4]].map(write => assert.rejects(write, { code: 'input_failed' }));
  const expected = [
    { type: 'input', data: 'first' }, { type: 'input', data: '\x02' }, { type: 'input', data: 'f' },
    { type: 'input', data: 'after prefix' }, { type: 'scroll', scroll: wheel }, { type: 'input', data: 'after wheel' },
    { type: 'input', data: 'plain' }, { type: 'input', data: '\x1b[5~' }, { type: 'input', data: 'after PgUp' },
  ];
  expected.forEach((frame, index) => {
    const id = index + 1;
    assert.equal(socket.sent.length, 2 + id);
    assert.deepEqual(socket.sent.at(-1), { ...frame, id });
    socket.receive(index === 0 || index === 4 ? { type: 'error', id, code: 'input_failed' } : { type: 'input-accepted', id });
  });
  await Promise.all([...writes.filter((_, index) => index !== 0 && index !== 4), ...rejected]);
  stream.close();
});

test('pipeline overflow identifies a non-head frame and leaves sent outcomes unknown', async () => {
  const { socket, stream } = attach('attach', undefined, true, true);
  socket.open();
  socket.receive(snapshot);
  socket.receive({ ...ready, inputWindow: 2 });
  const codeIs = (code: string) => (error: unknown) => error instanceof GatewayError && error.code === code;
  const sent = [stream.sendKeys(['a']), stream.sendKeys(['b'])].map(job => assert.rejects(job, codeIs('input_result_unknown')));
  const queued = assert.rejects(stream.sendKeys(['c']), codeIs('input_discarded'));
  socket.receive({ type: 'error', id: 3, code: 'input_window_full', discardAfter: false });
  await Promise.all([...sent, queued]);
  const end = await stream.ended;
  assert.equal(end.kind, 'error');
  if (end.kind === 'error') assert.ok(codeIs('input_window_full')(end.error));
  assert.deepEqual(socket.sent.slice(2).map(frame => frame.id), [1, 2]);
});

for (const code of ['machine_auth_required', 'input_failed']) test(`an ordered terminal error (${code}) still discards the tail`, async () => {
  const { socket, stream } = attach('attach', undefined, true, true);
  socket.open();
  socket.receive(snapshot);
  socket.receive({ ...ready, inputWindow: 2 });
  const codeIs = (code: string) => (error: unknown) => error instanceof GatewayError && error.code === code;
  const first = assert.rejects(stream.sendKeys(['a']), codeIs(code));
  const sentTail = assert.rejects(stream.sendKeys(['b']), codeIs('input_discarded'));
  const queuedTail = assert.rejects(stream.sendKeys(['c']), codeIs('input_discarded'));
  socket.receive({ type: 'error', id: 1, code, discardAfter: true });
  await Promise.all([first, sentTail, queuedTail]);
  assert.deepEqual(socket.sent.slice(2).map(frame => frame.id), [1, 2]);
  const end = await stream.ended;
  assert.equal(end.kind, 'error');
  if (end.kind === 'error') assert.ok(codeIs(code)(end.error));
});

test('inputWindow must be a supported integer on opted-in sockets only', async () => {
  for (const [optIn, window, accepted] of [
    [true, undefined, false], [true, 1, false], [true, 2, true], [true, 8, true],
    [true, 9, false], [true, 3.5, false], [true, '3', false], [false, 9, true],
  ] as const) {
    const { socket, stream } = attach('attach', undefined, true, optIn);
    socket.open();
    socket.receive(snapshot);
    socket.receive({ ...ready, inputWindow: window });
    assert.equal(await stream.inputReady, accepted);
    stream.close();
  }
});

test('upload drains the whole window and blocks later input until HTTP finishes', async t => {
  const requests: TestUpload[] = [];
  class TestUpload extends EventTarget {
    upload = new EventTarget();
    status = 200;
    response = { usedFallback: false };
    open() {}
    setRequestHeader() {}
    send() { requests.push(this); }
    abort() { this.dispatchEvent(new Event('abort')); }
    finish() {
      this.dispatchEvent(new Event('load'));
      this.dispatchEvent(new Event('loadend'));
    }
  }
  const original = Object.getOwnPropertyDescriptor(globalThis, 'XMLHttpRequest');
  Object.defineProperty(globalThis, 'XMLHttpRequest', { value: TestUpload, configurable: true });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, 'XMLHttpRequest', original);
    else Reflect.deleteProperty(globalThis, 'XMLHttpRequest');
  });
  const { socket, stream } = attach('attach', undefined, true, true);
  socket.open();
  socket.receive(snapshot);
  socket.receive({ ...ready, inputWindow: 2, imageToken: 'a'.repeat(32) });
  const first = stream.sendKeys(['a']);
  const second = stream.sendKeys(['b']);
  const upload = stream.attachImage!(new File(['fixture'], 'file.png', { type: 'image/png' }));
  const later = stream.write('after upload');
  assert.equal(socket.sent.at(-1)?.id, 2);
  assert.equal(requests.length, 0);
  socket.receive({ type: 'input-accepted', id: 1 });
  assert.equal(requests.length, 0);
  socket.receive({ type: 'input-accepted', id: 2 });
  assert.equal(requests.length, 1);
  assert.equal(socket.sent.at(-1)?.id, 2);
  requests[0].finish();
  assert.deepEqual(await upload, { usedFallback: false });
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'input', id: 3, data: 'after upload' });
  socket.receive({ type: 'input-accepted', id: 3 });
  await Promise.all([first, second, later]);
  stream.close();
});

test('only a rejected upgrade with an unsent user choice retains initial focus', async () => {
  for (const [type, focus, opened, expected] of [
    ['attach', undefined, false, true], ['attach', false, false, false],
    ['take-over', undefined, false, false], ['attach', undefined, true, false],
  ] as const) {
    const { socket, stream } = attach(type, focus);
    if (opened) socket.open();
    socket.disconnect(1006);
    assert.equal(isTransientEnd(await stream.ended), true);
    assert.equal(stream.pendingInitialFocus, expected);
    assert.equal(socket.sent.length, opened ? 1 : 0);
  }
});

test('automatic reconnect opts out of focus; explicit open and takeover omit the field', () => {
  for (const type of ['attach', 'take-over'] as const) {
    for (const focus of [false, undefined] as const) {
      const { socket, stream } = attach(type, focus);
      socket.open();
      assert.deepEqual(socket.sent[0], { type, hostId: 'local', terminalId: 'term-1', cols: 80, rows: 24,
        ...(focus === false ? { focus: false } : {}) });
      stream.close();
    }
  }
});

test('reselecting a pane sends only focus-pane on the same supported socket', () => {
  const { socket, stream } = attach('attach', false);
  stream.focusPane!();
  assert.equal(socket.sent.length, 0);
  socket.open();
  assert.deepEqual(socket.sent.map(frame => frame.type), ['attach', 'focus-pane']);
  stream.focusPane!();
  assert.deepEqual(socket.sent.at(-1), { type: 'focus-pane' });
  stream.close();
});

test('older gateways receive neither the focus flag nor focus-pane', () => {
  const { socket, stream } = attach('attach', false, false);
  stream.focusPane!();
  socket.open();
  stream.focusPane!();
  assert.deepEqual(socket.sent, [{ type: 'attach', hostId: 'local', terminalId: 'term-1', cols: 80, rows: 24 }]);
  stream.close();
});

test('pi reply jump requires input ownership and a miss does not close the stream', async () => {
  const { socket, stream } = attach();
  const jump = () => stream.scroll!({ action: 'pi-reply' });
  socket.open();
  socket.receive({ ...snapshot, role: 'observer' });
  await assert.rejects(jump());
  socket.receive(ready);
  const miss = jump();
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'scroll', id: 1, scroll: { action: 'pi-reply' } });
  socket.receive({ type: 'error', id: 1, code: 'pi_reply_not_found' });
  await assert.rejects(miss, /마지막 답변의 시작/);
  const found = jump();
  await setImmediate();
  socket.receive({ type: 'input-accepted', id: 2, offsetFromBottom: 9 });
  assert.equal(await found, 9);
  stream.close();
});

test('scroll requests share the input FIFO, and bottom/position return the acknowledged offset', async () => {
  const { socket, stream } = attach();
  const scroll = stream.scroll!;
  socket.open();
  socket.receive({ ...snapshot, role: 'observer' });
  await assert.rejects(scroll({ action: 'bottom' }));
  socket.receive(ready);
  const wheel = { action: 'wheel', steps: 2, row: 10, column: 4, modifiers: 0 } as const;
  const moved = scroll(wheel);
  const position = scroll({ action: 'position' });
  const bottom = scroll({ action: 'bottom' });
  const raw = stream.write('x');
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'scroll', id: 1, scroll: wheel });
  socket.receive({ type: 'input-accepted', id: 1 });
  assert.equal(await moved, undefined);
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'scroll', id: 2, scroll: { action: 'position' } });
  socket.receive({ type: 'input-accepted', id: 2, offsetFromBottom: 6 });
  assert.equal(await position, 6);
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'scroll', id: 3, scroll: { action: 'bottom' } });
  socket.receive({ type: 'input-accepted', id: 3, offsetFromBottom: 0 });
  assert.equal(await bottom, 0);
  await setImmediate();
  assert.deepEqual(socket.sent.at(-1), { type: 'input', id: 4, data: 'x' });
  socket.receive({ type: 'input-accepted', id: 4 });
  await raw;
  stream.close();
});

test('takeover rejects outstanding input; reconnect has its own replay offset and no old inputs', async () => {
  const first = attach();
  first.socket.open();
  first.socket.receive(snapshot);
  first.socket.receive(ready);
  const raw = assert.rejects(first.stream.write('not replayed'));
  const keys = assert.rejects(first.stream.sendKeys(['enter']));
  await setImmediate();
  first.socket.disconnect(4009);
  await Promise.all([raw, keys]);
  assert.deepEqual(await first.stream.ended, { kind: 'takeover' });
  assert.equal(first.socket.sent.some(frame => frame.type === 'send-keys'), false);

  const second = attach('take-over');
  second.socket.open();
  assert.equal(second.socket.sent[0].type, 'take-over');
  second.socket.receive(snapshot);
  second.stream.ack(4);
  assert.equal(second.socket.sent.length, 1);
  const reader = second.stream.output[Symbol.asyncIterator]();
  assert.deepEqual((await reader.next()).value, { data: Uint8Array.of(97, 98, 99), offset: 3, snapshotRole: 'writer' });
  second.stream.ack(3);
  second.stream.ack(3);
  assert.deepEqual(second.socket.sent.slice(1), [{ type: 'pty-ack', offset: 3 }]);
  second.socket.receive({ type: 'pty-data', data: btoa('d'), offset: 4 });
  second.socket.disconnect(4008);
  assert.equal(await second.stream.inputReady, false);
  assert.deepEqual(await second.stream.ended, { kind: 'flow-control', code: 4008 });
  assert.deepEqual((await reader.next()).value, { data: Uint8Array.of(100), offset: 4 });
  assert.equal((await reader.next()).done, true);
});

test('binary output is negotiated per connection and keeps offsets, roles, ACKs and input intact', async () => {
  const text = attach();
  text.socket.open();
  assert.equal('binaryOutput' in text.socket.sent[0], false);
  assert.equal(text.socket.binaryType, 'blob');
  // A connection that did not negotiate rejects binary output as a protocol error.
  text.socket.receiveRaw(binaryFrame(1, 0));
  assert.equal((await text.stream.ended).kind, 'error');

  const { socket, stream } = attach('attach', undefined, true, true, true);
  assert.equal(socket.binaryType, 'arraybuffer');
  socket.open();
  assert.equal(socket.sent[0].binaryOutput, true);
  assert.equal(socket.sent[0].inputPipeline, true);
  const reader = stream.output[Symbol.asyncIterator]();
  // An empty snapshot is still a snapshot; it carries only the header.
  socket.receiveRaw(binaryFrame(2, 0));
  socket.receiveRaw(binaryFrame(3, 3, [97, 98, 99]));
  socket.receiveRaw(binaryFrame(3, 4, [0xe2]));
  assert.deepEqual((await reader.next()).value, { data: new Uint8Array(), offset: 0, snapshotRole: 'observer' });
  assert.deepEqual((await reader.next()).value, { data: Uint8Array.of(97, 98, 99), offset: 3 });
  assert.deepEqual((await reader.next()).value, { data: Uint8Array.of(0xe2), offset: 4 });
  stream.ack(4);
  assert.deepEqual(socket.sent.at(-1), { type: 'pty-ack', offset: 4 });
  socket.receive({ ...ready, inputWindow: 2 });
  assert.equal(await stream.inputReady, true);
  const accepted = stream.write('x');
  assert.deepEqual(socket.sent.at(-1), { type: 'input', id: 1, data: 'x' });
  socket.receive({ type: 'input-accepted', id: 1 });
  await accepted;
  stream.close();

  const writer = attach('take-over', undefined, true, false, true);
  writer.socket.open();
  assert.equal(writer.socket.sent[0].type, 'take-over');
  assert.equal(writer.socket.sent[0].binaryOutput, true);
  writer.socket.receiveRaw(binaryFrame(1, 1, [65]));
  assert.equal((await writer.stream.output[Symbol.asyncIterator]().next()).value.snapshotRole, 'writer');
  writer.socket.receiveRaw(binaryFrame(3, 2, [66]));
  writer.socket.disconnect(4008);
  assert.deepEqual(await writer.stream.ended, { kind: 'flow-control', code: 4008 });
});

test('negotiated binary output rejects malformed frames and text output', async () => {
  const largeOffset = BigInt(Number.MAX_SAFE_INTEGER) + 1n;
  const cases: Array<[string, (socket: TestSocket) => void]> = [
    ['truncated header', socket => socket.receiveRaw(binaryFrame(1, 0).slice(0, 8))],
    ['unknown kind 0', socket => socket.receiveRaw(binaryFrame(0, 0))],
    ['unknown kind 4', socket => socket.receiveRaw(binaryFrame(4, 0))],
    ['data before snapshot', socket => socket.receiveRaw(binaryFrame(3, 1, [97]))],
    ['second snapshot', socket => { socket.receiveRaw(binaryFrame(1, 0)); socket.receiveRaw(binaryFrame(2, 0)); }],
    ['offset gap', socket => { socket.receiveRaw(binaryFrame(1, 0)); socket.receiveRaw(binaryFrame(3, 2, [97])); }],
    ['offset repeat', socket => { socket.receiveRaw(binaryFrame(1, 1, [97])); socket.receiveRaw(binaryFrame(3, 1, [98])); }],
    ['unsafe offset', socket => socket.receiveRaw(binaryFrame(1, largeOffset))],
    ['u64 maximum', socket => socket.receiveRaw(binaryFrame(1, 2n ** 64n - 1n))],
    ['blob payload', socket => socket.receiveRaw(new Blob([new Uint8Array(9)]))],
    ['text snapshot', socket => socket.receive(snapshot)],
    ['text data after snapshot', socket => { socket.receiveRaw(binaryFrame(1, 0)); socket.receive({ type: 'pty-data', data: btoa('a'), offset: 1 }); }],
  ];
  for (const [name, send] of cases) {
    const { socket, stream } = attach('attach', undefined, true, false, true);
    socket.open();
    send(socket);
    const ended = await stream.ended;
    assert.equal(ended.kind, 'error', name);
    assert.equal(await stream.inputReady, false, name);
    await assert.rejects(stream.write('after failure'), name);
  }
});

test('binary output keeps input failure and discard policy on JSON control messages', async () => {
  const { socket, stream } = attach('attach', undefined, true, true, true);
  socket.open();
  socket.receiveRaw(binaryFrame(1, 0));
  socket.receive({ ...ready, inputWindow: 3 });
  const codeIs = (code: string) => (error: unknown) => error instanceof GatewayError && error.code === code;
  const failed = assert.rejects(stream.write('first'), codeIs('input_failed'));
  const queued = assert.rejects(stream.write('second'), codeIs('input_discarded'));
  socket.receive({ type: 'error', id: 1, code: 'input_failed', discardAfter: true });
  await failed;
  await queued;
  assert.equal((await stream.ended).kind, 'error');
  // Neither the failed nor the queued input is sent again, even to a replacement stream.
  assert.deepEqual(socket.sent.filter(frame => frame.type === 'input').map(frame => frame.id), [1]);
  const fresh = attach('take-over', undefined, true, true, true);
  fresh.socket.open();
  assert.equal(fresh.socket.sent.some(frame => frame.type === 'input'), false);
});

test('transport follows refreshed capabilities so a rolled-back gateway never sees binaryOutput', () => {
  const sockets: TestSocket[] = [];
  const original = { WebSocket: globalThis.WebSocket, location: Object.getOwnPropertyDescriptor(globalThis, 'location') };
  class FakeWebSocket extends TestSocket {
    static CONNECTING = original.WebSocket.CONNECTING;
    static OPEN = original.WebSocket.OPEN;
    constructor() { super(); sockets.push(this); }
  }
  Object.defineProperty(globalThis, 'location', { value: { href: 'https://gateway.test/' }, configurable: true });
  globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket;
  try {
    const transport = new WebSocketTransport(['attach-focus', 'input-pipeline', 'pty-binary']);
    transport.attach('local', 'term-1', 80, 24, {});
    sockets[0].open();
    assert.equal(sockets[0].sent[0].binaryOutput, true);
    assert.equal(sockets[0].binaryType, 'arraybuffer');
    // An old gateway rejects unknown fields; the refreshed capability list drops the field.
    transport.updateCapabilities(['attach-focus', 'input-pipeline']);
    transport.attach('local', 'term-1', 80, 24, {});
    sockets[1].open();
    assert.equal('binaryOutput' in sockets[1].sent[0], false);
    assert.equal(sockets[1].sent[0].inputPipeline, true);
    assert.equal(sockets[1].binaryType, 'blob');
  } finally {
    globalThis.WebSocket = original.WebSocket;
    if (original.location) Object.defineProperty(globalThis, 'location', original.location);
    else Reflect.deleteProperty(globalThis, 'location');
  }
});

test('pipelined takeover keeps sent outcomes unknown and drops the unsent tail', async () => {
  const old = attach('attach', undefined, true, true);
  old.socket.open();
  old.socket.receive(snapshot);
  old.socket.receive({ ...ready, inputWindow: 2 });
  const codeIs = (code: string) => (error: unknown) => error instanceof GatewayError && error.code === code;
  const first = old.stream.sendKeys(['a']);
  const second = assert.rejects(old.stream.sendKeys(['b']), codeIs('input_result_unknown'));
  const unsent = assert.rejects(old.stream.sendKeys(['c']), codeIs('input_discarded'));
  // Only acknowledge after the takeover terminal event has made the queue unusable.
  old.socket.receive({ type: 'pty-exit', reason: 'takeover' });
  old.socket.receive({ type: 'input-accepted', id: 1 });
  await Promise.all([assert.rejects(first, codeIs('input_result_unknown')), second, unsent]);
  assert.deepEqual(await old.stream.ended, { kind: 'takeover' });
  assert.deepEqual(old.socket.sent.slice(2).map(frame => frame.id), [1, 2]);

  const fresh = attach('take-over', undefined, true, true);
  fresh.socket.open();
  fresh.socket.receive(snapshot);
  fresh.socket.receive({ ...ready, inputWindow: 2 });
  const write = fresh.stream.sendKeys(['d']);
  assert.deepEqual(fresh.socket.sent.slice(2), [{ type: 'send-keys', id: 1, keys: ['d'] }]);
  fresh.socket.receive({ type: 'input-accepted', id: 1 });
  await write;
  fresh.stream.close();
});

test('PTY exit code, attach busy and invalid offsets are distinguished', async () => {
  const exit = attach();
  exit.socket.open();
  exit.socket.receive({ type: 'pty-exit', reason: 'pty-exit', exitCode: 2 });
  assert.deepEqual(await exit.stream.ended, { kind: 'pty-exit', exitCode: 2 });
  const busy = attach();
  busy.socket.open();
  busy.socket.receive({ type: 'error', code: 'attach_busy' });
  const end = await busy.stream.ended;
  assert.ok(end.kind === 'error' && end.error instanceof GatewayError && end.error.code === 'attach_busy');
  const invalid = attach();
  invalid.socket.open();
  invalid.socket.receive({ ...snapshot, offset: 4 });
  assert.equal((await invalid.stream.ended).kind, 'error');
});

test('gateway shutdown and service restart close codes are retryable; clean close is not', async () => {
  for (const code of [1000, 1001, 1012]) {
    const { socket, stream } = attach();
    socket.disconnect(code, code === 1000 ? 'normal' : 'gateway-stopping');
    assert.equal(isTransientEnd(await stream.ended), code !== 1000);
  }
});

test('pane_not_found ends the stream and preserves the reason from a close frame', async () => {
  for (const closeOnly of [false, true]) {
    const missing = attach();
    missing.socket.open();
    if (closeOnly) missing.socket.disconnect(1011, 'pane_not_found');
    else missing.socket.receive({ type: 'error', code: 'pane_not_found' });
    const end = await missing.stream.ended;
    assert.ok(end.kind === 'error' && end.error instanceof GatewayError && end.error.code === 'pane_not_found');
  }
});

test('paste strips escape and C0/C1 controls and converts line breaks to returns outside bracketed mode', () => {
  const text = '가\x1b[201~나\r\n\t다\u009b\x03\x7f🙂';
  assert.equal(sanitizePaste(text, true), '가[201~나\r\n\t다🙂');
  assert.equal(sanitizePaste(text, false), '가[201~나\r 다🙂');
});

test('only an unbracketed paste containing a line break needs confirmation', () => {
  for (const newline of ['\r', '\n', '\r\n']) {
    assert.equal(needsPasteConfirmation(`가${newline}`, false), true);
    assert.equal(needsPasteConfirmation(`가${newline}`, true), false);
  }
  assert.equal(needsPasteConfirmation('한 줄\t', false), false);
});

test('paste limit counts UTF-8 bytes and oversized input does not close or block the socket', async () => {
  assert.equal(fitsPaste('a'.repeat(32768)), true);
  assert.equal(fitsPaste('a'.repeat(32769)), false);
  assert.equal(fitsPaste('🙂'.repeat(8192)), true);
  assert.equal(fitsPaste('🙂'.repeat(8193)), false);
  const { socket, stream } = attach();
  socket.open();
  socket.receive({ ...snapshot, role: 'observer' });
  const reader = stream.output[Symbol.asyncIterator]();
  assert.equal((await reader.next()).value?.snapshotRole, 'observer');
  socket.receive(ready);
  await assert.rejects(stream.write('\r'.repeat(150000)), { code: 'input_too_large' });
  assert.equal(socket.sent.some(frame => frame.type === 'input'), false);
  const ok = stream.write('한');
  await setImmediate();
  const frame = socket.sent.at(-1);
  assert.equal(frame?.data, '한');
  socket.receive({ type: 'input-accepted', id: frame?.id });
  await ok;
  stream.close();
});
