import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('../public/sw.js', import.meta.url), 'utf8');
const origin = 'https://pc.example.test';
type PushEvent = {
  data?: { json(): unknown };
  notification?: { data: unknown; close(): void };
  waitUntil(promise: Promise<unknown>): void;
};

function worker(hasTab: boolean) {
  const events = new Map<string, (event: PushEvent) => void>();
  const actions: unknown[][] = [];
  const current = {
    url: `${origin}/`,
    async focus() { actions.push(['focus']); return this; },
    postMessage(message: unknown) { actions.push(['message', message]); },
  };
  runInNewContext(source, { URL, self: {
    location: { origin },
    addEventListener(type: string, callback: (event: PushEvent) => void) { events.set(type, callback); },
    registration: { async showNotification(...args: unknown[]) { actions.push(['show', ...args]); } },
    clients: {
      async matchAll() { return hasTab ? [{ url: `${origin}/pair` }, current] : []; },
      async openWindow(url: string) { actions.push(['open', url]); },
    },
  } });
  return {
    actions: () => JSON.parse(JSON.stringify(actions)) as unknown[][],
    async emit(type: string, event: Omit<PushEvent, 'waitUntil'>) {
      const waits: Promise<unknown>[] = [];
      events.get(type)?.({ ...event, waitUntil: promise => waits.push(promise) });
      await Promise.all(waits);
    },
  };
}

test('service worker displays the push and focuses a beardr tab before selecting the exact pane', async () => {
  const sw = worker(true);
  const data = { machineId: 'ssh:remote', paneId: 'w1:p1' };
  await sw.emit('push', { data: { json: () => ({
    title: '편집기', body: '작업이 끝났습니다', tag: 'ssh:remote/w1:p1', machine_id: data.machineId, pane_id: data.paneId,
  }) } });
  let closed = false;
  await sw.emit('notificationclick', { notification: { data, close() { closed = true; } } });
  assert.equal(closed, true);
  assert.deepEqual(sw.actions(), [
    ['show', '편집기', { body: '작업이 끝났습니다', tag: 'ssh:remote/w1:p1', icon: '/icons/icon-192.png', data }],
    ['focus'], ['message', { type: 'select-pane', ...data }],
  ]);
});

test('notification click on a cold start keeps routing on the same origin', async () => {
  const sw = worker(false);
  await sw.emit('notificationclick', { notification: { data: { machineId: 'local', paneId: 'w1:p2' }, close() {} } });
  assert.deepEqual(sw.actions(), [['open', `${origin}/?push-machine=local&push-pane=w1%3Ap2`]]);
});
