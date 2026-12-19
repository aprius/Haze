// Haze Remote's service worker: shows pushes from the remote bridge and answers from the notification.
"use strict";

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (e) => e.waitUntil(self.clients.claim()));

function token() {
  return new Promise((resolve) => {
    const req = indexedDB.open("haze", 1);
    req.onupgradeneeded = () => req.result.createObjectStore("kv");
    req.onerror = () => resolve(null);
    req.onsuccess = () => {
      const get = req.result.transaction("kv").objectStore("kv").get("token");
      get.onsuccess = () => resolve(get.result || null);
      get.onerror = () => resolve(null);
    };
  });
}

self.addEventListener("push", (e) => {
  let data = {};
  try {
    data = e.data ? e.data.json() : {};
  } catch {
    data = { title: "Haze", body: e.data ? e.data.text() : "" };
  }
  const approval = data.kind === "approval";
  e.waitUntil(
    self.registration.showNotification(data.title || "Haze", {
      body: data.body || "",
      tag: data.id || undefined,
      data,
      icon: "/icon-256.png",
      badge: "/icon-256.png",
      requireInteraction: approval,
      // Shown where the system supports buttons on notifications (Android, desktop).
      actions: approval
        ? [
            { action: "allow", title: "Allow" },
            { action: "deny", title: "Deny" },
          ]
        : [],
    }),
  );
});

async function openApp(id) {
  const url = id ? "/#item=" + id : "/";
  const windows = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  for (const w of windows) {
    if ("focus" in w) {
      await w.navigate(url).catch(() => {});
      return w.focus();
    }
  }
  return self.clients.openWindow(url);
}

self.addEventListener("notificationclick", (e) => {
  const data = e.notification.data || {};
  e.notification.close();
  if (e.action === "allow" || e.action === "deny") {
    e.waitUntil(
      (async () => {
        const t = await token();
        const res = t
          ? await fetch("/api/act", {
              method: "POST",
              headers: { Authorization: "Bearer " + t, "Content-Type": "application/json" },
              body: JSON.stringify({ action: e.action, id: data.id }),
            }).catch(() => null)
          : null;
        // Already answered, or not reachable: show the app instead.
        if (!res || !res.ok) await openApp(data.id);
      })(),
    );
    return;
  }
  e.waitUntil(openApp(data.id));
});
