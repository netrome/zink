// The zink service worker: keeps a copy of the app (the "shell": page,
// script, wasm, icons) so it starts without a network, and shows
// notifications where a page may not (Android Chrome). It never sees a
// message, a key, or a relay connection — those live in the page.
//
// app/ui/build-web.sh fills in the two constants: the list of the bundle's
// files, and a hash of their contents. A new deploy is therefore a new
// worker, byte for byte, which is how a browser notices one.
const VERSION = "__VERSION__";
const FILES = __FILES__;

const CACHE = "zink-shell-" + VERSION;

// A new version downloads whole, beside the one in use, or not at all.
// Past the browser's HTTP cache: a stale file here would be pinned.
self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((cache) => cache.addAll(FILES.map((file) => new Request(file, { cache: "reload" })))),
  );
});

// Once this version is the one in use, the others are dead weight.
self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((names) =>
        Promise.all(
          names
            .filter((name) => name.startsWith("zink-shell-") && name !== CACHE)
            .map((name) => caches.delete(name)),
        ),
      ),
  );
});

// The page asks for this at startup, when it finds a downloaded version
// waiting (app/ui/src/web/boot.js) — never while the app is running.
self.addEventListener("message", (event) => {
  if (event.data === "activate") self.skipWaiting();
});

// The shell comes from this version's copy, so a launch never mixes files
// from two deploys. Anything else goes to the network untouched.
self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET" || new URL(request.url).origin !== self.location.origin) return;
  event.respondWith(
    caches.open(CACHE).then(async (cache) => {
      const wanted = request.mode === "navigate" ? "index.html" : request;
      return (await cache.match(wanted)) || fetch(request);
    }),
  );
});

// A tapped notification brings the app forward, or opens it, on the chat it
// is about. A page that was open when this worker first installed is not yet
// "controlled" by it, and is the running app all the same.
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const chat = event.notification.data?.chat;
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((windows) => {
      if (windows.length === 0) {
        // Read by the page at its start (app/ui/src/web.rs).
        return self.clients.openWindow(self.registration.scope + (chat ? "#CHAT:" + chat : ""));
      }
      for (const window of windows) window.postMessage({ chat });
      return windows[0].focus();
    }),
  );
});
