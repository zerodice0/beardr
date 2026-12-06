self.addEventListener('install', event => { event.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', event => { event.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', () => { /* Network only: let the browser handle the request. */ });

self.addEventListener('push', event => {
  if (!event.data) return;
  let payload;
  try { payload = event.data.json(); } catch { return; }
  if (typeof payload?.title !== 'string' || typeof payload.body !== 'string' || typeof payload.tag !== 'string') return;
  event.waitUntil(self.registration.showNotification(payload.title, {
    body: payload.body,
    tag: payload.tag,
    icon: '/icons/icon-192.png',
    data: { machineId: payload.machine_id, paneId: payload.pane_id },
  }));
});

self.addEventListener('notificationclick', event => {
  event.notification.close();
  const { machineId, paneId } = event.notification.data ?? {};
  const message = typeof machineId === 'string' && machineId && typeof paneId === 'string' && paneId
    ? { type: 'select-pane', machineId, paneId } : null;
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    for (const client of windows) {
      const url = new URL(client.url);
      if (url.origin !== self.location.origin || !['/', '/index.html'].includes(url.pathname) || url.searchParams.get('transport') === 'fake') continue;
      try {
        const focused = await client.focus();
        if (message) focused.postMessage(message);
        return;
      } catch { /* The tab may have closed while focusing it. */ }
    }
    const url = new URL('/', self.location.origin);
    // On a cold open there may not be a message listener yet.
    if (message) {
      url.searchParams.set('push-machine', machineId);
      url.searchParams.set('push-pane', paneId);
    }
    await self.clients.openWindow(url.href);
  })());
});
