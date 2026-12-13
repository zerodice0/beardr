import assert from 'node:assert/strict';
import test from 'node:test';
import { createPreviewPoller, lastLines, type PreviewRead } from '../src/pane-preview.ts';
import type { PreviewTarget } from '../src/transport.ts';

const target = (id: string): PreviewTarget => ({ hostId: 'local', paneId: `w1:${id}`, terminalId: id });

/** A manual clock: timers fire only when the test advances time. */
function clock() {
  let time = 0;
  const timers: { at: number; run: () => void; id: number }[] = [];
  let next = 0;
  return {
    now: () => time,
    setTimer: (run: () => void, ms: number) => { const id = next++; timers.push({ at: time + ms, run, id }); return id; },
    clearTimer: (id: unknown) => { const index = timers.findIndex(timer => timer.id === id); if (index >= 0) timers.splice(index, 1); },
    async advance(ms: number) {
      const end = time + ms;
      for (;;) {
        timers.sort((a, b) => a.at - b.at);
        const due = timers[0];
        if (!due || due.at > end) break;
        timers.shift();
        time = due.at;
        due.run();
        for (let i = 0; i < 10; i++) await Promise.resolve();
      }
      time = end;
    },
  };
}

test('only visible rows are read, one at a time, and each row at its interval', async () => {
  const time = clock();
  const calls: string[] = [];
  let inFlight = 0;
  let overlap = 0;
  const read: PreviewRead = async ({ terminalId }) => {
    inFlight++; overlap = Math.max(overlap, inFlight);
    calls.push(terminalId);
    await Promise.resolve();
    inFlight--;
    return { text: `screen ${terminalId}` };
  };
  const shown = new Map<string, string | undefined>();
  const poller = createPreviewPoller({ read: () => read, ...time, active: () => true, intervalMs: 3000, gapMs: 300 });
  let aVisible = true;
  poller.watch({ target: target('a'), visible: () => aVisible, update: text => shown.set('a', text) });
  poller.watch({ target: target('b'), visible: () => false, update: text => shown.set('b', text) });
  await time.advance(1000);
  assert.deepEqual(calls, ['a']);
  assert.equal(shown.get('a'), 'screen a');
  assert.equal(shown.has('b'), false);
  await time.advance(3000);
  assert.deepEqual(calls, ['a', 'a']);
  aVisible = false;
  const count = calls.length;
  await time.advance(20_000);
  assert.equal(calls.length, count);
  assert.equal(overlap, 1);
});

test('a rolling six-read budget serves all nine visible rows even when repeatedly woken', async () => {
  const time = clock();
  const calls: { id: string; time: number }[] = [];
  const read: PreviewRead = async ({ terminalId }) => {
    calls.push({ id: terminalId, time: time.now() });
    return { text: terminalId };
  };
  const poller = createPreviewPoller({ read: () => read, ...time, active: () => true });
  const ids = Array.from({ length: 9 }, (_, i) => String(i));
  for (const id of ids) poller.watch({ target: target(id), visible: () => true, update() {} });
  for (let i = 0; i < 600; i++) { poller.wake(); await time.advance(100); }
  for (const id of ids) assert.ok(calls.filter(call => call.id === id).length > 1, id);
  for (let i = 1; i < calls.length; i++) {
    assert.ok(calls[i].time - calls[i - 1].time >= 300);
    if (i >= 6) assert.ok(calls[i].time - calls[i - 6].time >= 3000);
  }
});

test('a refused pane clears its preview and backs off; a missing reader reads nothing', async () => {
  const time = clock();
  let calls = 0;
  let reader: PreviewRead | undefined = async () => { calls++; throw Object.assign(new Error('gone'), { status: 409 }); };
  const seen: (string | undefined)[] = [];
  const poller = createPreviewPoller({ read: () => reader, ...time, active: () => true });
  poller.watch({ target: target('a'), visible: () => true, update: text => seen.push(text) });
  await time.advance(100);
  assert.equal(calls, 1);
  assert.deepEqual(seen, [undefined]);
  await time.advance(5000);
  assert.equal(calls, 1, 'backed off for longer than one interval');
  await time.advance(10_000);
  assert.ok(calls >= 2);
  const before = calls;
  reader = undefined;
  await time.advance(120_000);
  assert.equal(calls, before);
});

test('a hidden page reads nothing, and a returning watcher shows the cached screen at once', async () => {
  const time = clock();
  let page = false;
  let calls = 0;
  const read: PreviewRead = async () => { calls++; return { text: 'cached' }; };
  const poller = createPreviewPoller({ read: () => read, ...time, active: () => page });
  const first: (string | undefined)[] = [];
  const stop = poller.watch({ target: target('a'), visible: () => true, update: text => first.push(text) });
  await time.advance(10_000);
  assert.equal(calls, 0);
  page = true;
  poller.wake();
  await time.advance(100);
  assert.deepEqual(first, ['cached']);
  stop();
  const second: (string | undefined)[] = [];
  poller.watch({ target: target('a'), visible: () => true, update: text => second.push(text) });
  assert.deepEqual(second, ['cached']);
});

test('every read replaces the shown text, because the gateway has no revision to compare', async () => {
  const time = clock();
  const screens = ['one', 'two'];
  const read: PreviewRead = async () => ({ text: screens.shift() ?? 'two' });
  const seen: (string | undefined)[] = [];
  const poller = createPreviewPoller({ read: () => read, ...time, active: () => true });
  poller.watch({ target: target('a'), visible: () => true, update: text => seen.push(text) });
  await time.advance(7000);
  assert.deepEqual(seen.slice(0, 2), ['one', 'two']);
});

test('lastLines keeps the end of the screen', () => {
  assert.equal(lastLines('a\nb\nc', 2), 'b\nc');
  assert.equal(lastLines('a', 3), 'a');
});
