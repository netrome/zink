# 0005 · The browser client is a second shell over the same client

- **Status:** Accepted
- **Date:** 2026-11-28
- **Tenets:** 5 (relays are untrusted infrastructure), 9 (p2p when possible, relayed when necessary)
- **Where it landed:** project 11-pwa · S1–S6 (supersedes the *deferral* in
  [0001](./0001-native-first-client.md); the native-first choice itself stands)

## Context

ADR 0001 deferred the browser client because it carried the MVP's hardest costs:
Web Push, an evictable keystore, TLS and domain operations, and no hole-punching.
What changed is the goal. Trying zink meant installing an APK; a link that opens in
a browser is the cheapest way to let someone try it. That client does not have to
be the one people keep — the native app remains that — so it may be weaker where
the browser is weaker, as long as it says so.

Two shapes were on the table: a second *implementation* (the interop proof 0001
imagined), or the same Rust client compiled to wasm with a browser-specific edge.

## Decision

The browser client is **a second shell over the same code**, not a second
implementation:

- `zink-client` builds and runs on wasm32 unchanged in its logic; the ports keep
  their signatures and `Send` bounds. Only adapters differ: IndexedDB for the
  store and the keystore, iroh's wasm transport, one clock for both targets
  (ADR 0004, addendum).
- The command layer is one crate (`app/commands`) shared by both shells. Tauri
  forwards to it over IPC; the web shell links it into the UI's wasm module and
  calls it in-process. The UI is the same code in both.
- The app is **a static bundle, detached from relays**. Any HTTPS host can serve
  it; no relay serves or knows about it, and it has no privileged relay.

It is deliberately a weaker client, and four limits are part of the decision:

- **Relay-only.** A browser has no UDP: every connection, including to a mailbox,
  goes by key through a relay's URL over a WebSocket. The relay therefore homes
  its mailbox endpoint on its own relay server, and that URL must be `https://`
  (a reverse proxy; the relay binary still serves plain HTTP, ADR 0003).
- **Usable while open.** No Web Push, no service-worker decryption, no background
  delivery. A closed tab is an offline device, which the model already has.
- **Evictable identity.** The key and state live in IndexedDB, which the browser
  may clear. The client asks for persistence and reports the answer; it adds no
  backup primitive. Pairing with a second device is the recovery path, and "I
  want to keep this identity" is answered by the native app.
- **One live instance per origin**, enforced with a Web Lock taken before any
  client opens: two tabs would be two endpoints sharing one key and one store.

## Consequences

- One codebase to change: a UI or command change lands in both shells at once,
  and the native suites keep covering the logic. What only a browser can prove
  has its own tier (headless Chromium: the store contract, the client against a
  real relay, and the app end to end).
- **The app host is a trusted party, and trusted more than an APK builder.** An
  APK is trusted once, at install; the host is trusted on every page load and can
  serve one user different code at any time. Tenet 5 constrains relays, not this
  role — it is a different party even when one person runs both. A
  content-security policy narrows what a compromised page can do and is a
  follow-up; it does not change who is trusted.
- **Installed is not pinned.** The service worker keeps a copy of the app so it
  starts offline, but the browser asks the host for a newer worker on every
  launch, and a newer one takes over on the launch after it has downloaded. That
  is how a fix reaches users, and it is also the host's standing ability to
  change the code: installing to the home screen does not turn the host into a
  one-time trust like an APK. The worker holds the app's files and shows its
  notifications; keys, messages and relay connections stay in the page.
- **An invite link is a contact code in the address's fragment**
  (`https://<app>/#ZINK:…`). Browsers do not send a fragment to the server, so
  the host serves the app without learning who invited whom; the app reads the
  code and clears it from the address bar. Any page can make such a link, so a
  code that arrives by one is never added without the user's say, where a code
  the user scanned or pasted themselves is.
- **One identity per origin.** IndexedDB is origin-scoped, so the same person on
  two hosts of the app is two devices, linked by the existing pairing flow. No
  new identity concept.
- A browser user reaches only contacts whose relays are browser-reachable: the
  mailbox homed on the relay server, behind an `https://` URL.
- No interop proof comes from this: both shells are one implementation. If a
  second implementation is ever wanted for that purpose, it is a separate
  decision.
- Revisit if the browser client stops being the try-out client — background
  delivery or a durable identity would each be a new decision, and the first is a
  protocol change (a push-subscription message).

## Ties to the philosophy

Tenet 9 says browsers ride relays while native clients get direct paths; this
decision takes that at face value instead of fighting it — the browser client is
relayed, says so, and leaves hole-punching to the client that can do it. Tenet 5
holds exactly as before: the relay in the path sees ciphertext and routes by key,
and the `https://` certificate in front of it authenticates nothing zink relies
on — peers and mailboxes are still pinned by endpoint key. What this ADR adds is
honesty about the one new party a web app brings, the host that serves the code,
which no tenet covered because no native build has one.
