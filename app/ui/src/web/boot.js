// The page's side of the service worker (app/web/sw.js), in the language
// that API speaks. Linked into the bundle by wasm-bindgen (src/web.rs).

// How long a waiting version gets to take over before this launch goes on
// with the one it has.
const TAKEOVER_MS = 3000;

// Register the worker, and if a newer version of the app has finished
// downloading since the last launch, switch to it now: the page reloads
// and this never returns. Called before anything else starts, so the app
// is never swapped out from under a running session.
//
// A browser without service workers (or a page not served over HTTPS)
// just runs the app from the network.
export async function use_latest_version() {
  if (!("serviceWorker" in navigator)) return;
  try {
    const workers = navigator.serviceWorker;
    const registration = await workers.register("sw.js", { updateViaCache: "none" });
    if (!registration.waiting || !workers.controller) return;
    await new Promise((give_up) => {
      workers.addEventListener("controllerchange", () => location.reload());
      registration.waiting.postMessage("activate");
      setTimeout(give_up, TAKEOVER_MS);
    });
  } catch (error) {
    console.warn("zink: no service worker:", error);
  }
}

// What to do with the chat of a tapped notification.
let chat_tapped = () => {};

export function on_chat_tapped(handler) {
  chat_tapped = handler;
  // From the service worker, which is told of the tap.
  navigator.serviceWorker?.addEventListener("message", (event) => {
    if (event.data?.chat) handler(event.data.chat);
  });
}

// Show a notification about a message in `chat`. Through the service
// worker where there is one: Android Chrome refuses notifications a page
// creates itself.
export async function notify(title, body, chat) {
  try {
    const options = { body, data: { chat } };
    if ("serviceWorker" in navigator) {
      const registration = await navigator.serviceWorker.getRegistration();
      if (registration) return await registration.showNotification(title, options);
    }
    new Notification(title, options).onclick = () => {
      window.focus();
      chat_tapped(chat);
    };
  } catch (error) {
    console.warn("zink: notification not shown:", error);
  }
}
