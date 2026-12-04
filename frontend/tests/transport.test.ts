import assert from 'node:assert/strict';
import test from 'node:test';
import { FakeTransport } from '../src/fake-transport.ts';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(finish => { resolve = finish; });
  return { promise, resolve };
}

test('raw and logical input share one stream FIFO, including asynchronous sends and failures', async () => {
  const actions: string[] = [];
  const gate = deferred();
  const started = deferred();
  const fake = new FakeTransport(async input => {
    const value = input.kind === 'raw' ? input.data : input.keys.join(',');
    actions.push(value);
    if (value === 'raw') { started.resolve(); await gate.promise; }
    if (value === 'broken') throw new Error('send failed');
  });
  const [pane] = await fake.listPanes();
  const attach = (takeover = false) => fake.attach(pane.host.id, pane.terminalId, 40, 16, { takeover });
  const stream = attach();
  try {
    await assert.rejects(stream.write('too early'));
    assert.equal(await stream.inputReady, true);
    const first = stream.write('raw');
    const failed = assert.rejects(stream.sendKeys(['broken']), /send failed/);
    const last = stream.write('later');
    await started.promise;
    assert.deepEqual(actions, ['raw']);
    gate.resolve();
    await Promise.all([first, failed, last]);
    assert.deepEqual(actions, ['raw', 'broken', 'later']);
    assert.throws(() => attach(), /이미/);
    const next = attach(true);
    try {
      assert.deepEqual(await stream.ended, { kind: 'takeover' });
      await assert.rejects(stream.sendKeys(['stale']));
      assert.equal(await next.inputReady, true);
      await next.write('new');
      assert.deepEqual(actions, ['raw', 'broken', 'later', 'new']);
    } finally { next.close(); }
    assert.deepEqual(await next.ended, { kind: 'normal' });
  } finally { stream.close(); }
  const cancelled = attach();
  cancelled.close();
  assert.equal(await cancelled.inputReady, false);
});

for (const end of ['normal', 'takeover'] as const) {
  test(`${end} rejects the active send and discards waiting input`, async () => {
    const recorder = deferred();
    const started = deferred();
    const actions: string[] = [];
    const fake = new FakeTransport(async input => {
      actions.push(input.kind);
      started.resolve();
      await recorder.promise;
    });
    const [pane] = await fake.listPanes();
    const attach = (takeover = false) => fake.attach(pane.host.id, pane.terminalId, 40, 16, { takeover });
    const stream = attach();
    try {
      await stream.inputReady;
      const send = end === 'normal' ? stream.sendKeys(['up']) : stream.write('raw');
      const waiting = end === 'normal' ? stream.write('not sent') : stream.sendKeys(['up']);
      const rejected = assert.rejects(send, /보내는 중에 연결이 끊겼습니다/);
      const skipped = assert.rejects(waiting);
      await started.promise;
      if (end === 'normal') stream.close();
      else attach(true).close();
      assert.deepEqual(await stream.ended, { kind: end });
      await Promise.all([rejected, skipped]);
      assert.deepEqual(actions, [end === 'normal' ? 'logical' : 'raw']);
    } finally {
      recorder.resolve();
      stream.close();
    }
  });
}
