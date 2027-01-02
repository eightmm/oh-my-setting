// No fetch handler, cache, message contents, project name, or session identifier.
// It serves no page, so a new one waits for none.
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("push", (event) => {
  event.waitUntil(self.registration.showNotification("OMS", {
    body: /^ko\b/.test(navigator.language) ? "Pi에 새 소식이 있습니다. OMS를 열어 확인하세요." : "Pi has an update. Open OMS to review it.", icon: "/icon-192.png", tag: "oms-pi-update",
  }));
});
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const tabs = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const tab = tabs.find((c) => new URL(c.url).pathname === "/");
    // The page knows which conversation that is.
    if (tab) { tab.postMessage("pushed"); await tab.focus(); }
    else await self.clients.openWindow("/#/pushed");
  })());
});
