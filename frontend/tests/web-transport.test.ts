import { isTransientEnd } from '../src/reconnect.ts';
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { fitsPaste, needsPasteConfirmation, sanitizePaste } from '../src/terminal-paste.ts';
import { GatewayError, webSocketStream } from '../src/web-transport.ts';

class TestSocket extends EventTarget {
  readyState = WebSocket.CONNECTING as number;
  sent: Array<Record<string, unknown>> = [];
  send(data: string) { this.sent.push(JSON.parse(data)); }
  open() { this.readyState = WebSocket.OPEN; this.dispatchEvent(new Event('open')); }
  close() { this.disconnect(1000); }
  disconnect(code: number, reason = '') {
    this.readyState = WebSocket.CLOSED;
    this.dispatchEvent(Object.assign(new Event('close'), { code, reason }));
  }
  receive(data: object) { this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify(data) })); }
}
function attach(type: 'attach' | 'take-over' = 'attach', focus?: false, supportsFocus = true, supportsInputPipeline = false) {
  const socket = new TestSocket();
  const stream = webSocketStream(socket as unknown as WebSocket,
    { type, hostId: 'local', terminalId: 'term-1', cols: 80, rows: 24, focus }, supportsFocus, supportsInputPipeline);
  return { socket, stream };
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
