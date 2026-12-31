// No fetch handler, cache, message contents, project name, or session identifier.
self.addEventListener("push", (event) => {
  event.waitUntil(self.registration.showNotification("OMS", {
    body: "Pi has an update. Open OMS to review it.", icon: "/icon-192.png", tag: "oms-pi-update",
  }));
});
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const tabs = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const tab = tabs.find((c) => new URL(c.url).pathname === "/");
    if (tab) await tab.focus();
    else await self.clients.openWindow("/");
  })());
});
