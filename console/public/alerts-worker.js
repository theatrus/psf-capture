// Notification clicks only. This worker handles no requests, keeps no
// session or image data and cannot start a command or open a new page.
self.addEventListener('notificationclick', event => {
  event.notification.close();
  const token = event.notification.data?.token;
  if (!token) return;
  event.waitUntil((async () => {
    const tabs = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    const base = new URL('./', self.location.href);
    for (const tab of tabs) {
      const url = new URL(tab.url);
      if (url.origin === base.origin && (url.pathname === base.pathname || url.pathname === base.pathname + 'index.html')) {
        tab.postMessage({ type: 'capture-alert', token });
      }
    }
  })());
});
