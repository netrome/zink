# PWA: the browser client, as a second shell over the same core

> **Status: 💡 proposed (2026-11-28), to scope.** Trigger: zink is fun
> enough to share, and "open this link" is a far lower bar for friends
> than sideloading an APK. ADR 0001 deferred the PWA to post-MVP as the
> second implementation; projects 3 and 9 put transport, time, entropy,
> and storage behind ports, which is what makes this a shell rather than
> a rewrite.

## TL;DR

Ship the existing Leptos UI as an installable PWA running `zink-client`
in WASM, talking to the world only through HTTPS/wss relays. **Usable
while open** is the bar: Web Push (wake-up while closed) is a follow-up
project, not this one.

The work is mostly plumbing:

1. `zink-client`'s `client` module compiles and runs on `wasm32`. Today
   everything but the A6 spike is `cfg(not(target_family = "wasm"))`.
2. Browser adapters behind the existing ports: an IndexedDB `Store` and
   a browser keystore, plus clock, RNG, and spawn. Before that, the ports
   drop their `Send` bounds and every shell runs the client on one
   single-threaded runtime (decided 2026-11-28, below).
3. The Tauri command layer (`app/src-tauri/src/lib.rs`, about 2k lines and
   43 commands) moves into a shared crate, so both shells call one
   implementation. The UI's single seam (`app/ui/src/invoke.rs`) gets a
   second backend that calls it in-process.
4. PWA packaging (manifest, shell-caching service worker, icons). The app
   is a plain static bundle, deployed independently of any relay.

## What a browser device is (and isn't)

- **Always relayed.** No UDP and no hole-punching, so every connection is
  relayed QUIC over wss. This is still end-to-end encrypted, per tenet 9's
  "relayed when necessary".
- **Reaches only HTTPS relays.** A browser dials a relay's mailbox
  endpoint, and a peer, *by key through its `relay_url`*. A `RelayEntry`
  with no `relay_url`, or a plain-`http://` one, is unreachable from a
  page served over HTTPS (mixed content). Those relays must surface as an
  honest "unreachable from this device" state, never as a silent drop.
- **Serves only while open.** History, who-is, and re-wrap answers come
  from the tab; when it's closed the browser device is offline, and that
  is already a modelled state.
- **One identity per origin.** IndexedDB is origin-scoped, so the same
  person using the app from two origins is **two devices**. That fits the
  model: the existing pairing flow (`recognize_device`) links them, and no
  new identity concept is needed.
- **Evictable storage.** The browser may drop the keystore. Mitigations:
  ask for `navigator.storage.persist()`, and make device pairing the
  recovery path (a recognized sibling re-wraps the backlog). No new
  backup primitive.

## Decisions to scope

| Decision | Proposed resolution |
|---|---|
| `Send` bounds on ports | **Resolved 2026-11-28: drop them.** Ports lose `+ Send` on their futures and `Send + Sync` as supertraits (`'static` stays). The core's three spawns (serve loop, blob-push serve loop, per-request handler) become `spawn_local`, and **every edge runs the client on one single-threaded runtime**: current-thread tokio plus a `LocalSet` natively, the browser's event loop in WASM. Both shells share one runtime model, with no `Send` shim, no `unsafe`, and no `cfg`-split port signatures. Rejected alternatives: a `Send` shim in the browser adapters (an `unsafe` soundness argument that lives forever), and a `MaybeSend` alias (two runtime models, with native multi-threaded and the browser not). The iroh adapter's internal `tokio::spawn`s handle only iroh types and stay as they are; iroh itself runs fine on a current-thread runtime. CPU-heavy work (hashing and encrypting image blobs) now blocks the client thread while it runs; move it to `spawn_blocking` **only if that shows up in practice**. |
| Who serves the app | The **app host is a trusted role**, separate from the relay role: whoever serves the JS can steal keys, just as whoever builds the APK can. Tenet 5 constrains *relays*; the app host is a different party, even when one person happens to run both, and the docs must say plainly what it trusts. Recorded in the new ADR. |
| App hosting | **Resolved 2026-11-28: the app is detached from relays.** It is a plain static bundle (HTML, WASM, JS, manifest, service worker) that any HTTPS static host can serve. The relay neither serves nor knows about it, and the app has no privileged relay: it dials whatever relays the user's profile and contacts name. Hosting it next to a relay behind the same reverse proxy is a deployment choice, not a feature. |
| TLS for relays | **Terminated by the operator's reverse proxy**, as on the home relay today. ADR 0003's `tls: None` stays true of the binary; the ADR gains a note that a browser-reachable relay needs a proxied `https://` `relay_url`. Trust still rests on iroh keys, never on the webPKI cert. |
| Command-layer sharing | **Extract into a shared crate** (e.g. `app/commands`) exposing one `dispatch(cmd, args)` that runs on the client's thread. It is generic over a small edge port for what differs between shells: emit event, show notification. Tauri reaches it from the client thread's channel; the browser calls it via `spawn_local`. Duplicating the command layer is rejected outright, because two copies would drift on every UI slice. |
| Keystore at rest | **Parity with native**: plaintext in IndexedDB, as native is a plaintext file today. At-rest encryption remains the keystore follow-up for both shells. |
| Testing browser adapters | Core logic is already covered natively on doubles. The open question is how to run the store contract suite against the IndexedDB adapter: `wasm-bindgen-test` in a headless browser (one new dev-dependency, plus a browser in the Nix dev shell) or `node --test` against a JS shim. Decide in S2. |
| QR scanning | **Paste the `ZINK:` code** for v1; camera scanning (`BarcodeDetector`/`getUserMedia`) is a follow-up. |

## Constraints fixed by canon

- No plaintext through a relay and no content in a push. The service
  worker caches the app shell only; **service-worker decryption stays
  deferred**.
- Tauri behavior is unchanged by the command-layer extraction: the
  native app is the regression net, and the e2e and app tests keep
  passing untouched.
- No protocol change is expected. `RelayEntry.relay_url` already carries
  the URL a browser needs. If scoping finds otherwise, it becomes a SPEC
  §11 proposal first.
- No Web Push, gossip, or new wake-up path. "Usable while open" is the
  whole bar.

## Slices (draft)

### Phase A: the core runs in a browser

- **S0 · Spike: lift the gates.** Remove the `client`-module `cfg` gates
  and build for `wasm32-unknown-unknown`, to turn the grep-level blocker
  list into a compiler-verified one. Known blockers: `std::fs` in
  `keystore.rs`/`state.rs`, spawn and `std::time` sites, and the
  native-only `iroh-relay` `test-utils` edge in `net.rs`. Also verify:
  - `iroh-blobs` 0.103 works on wasm with a memory store;
  - whether tokio's `LocalRuntime` is stable on the pinned toolchain (it
    would replace the `LocalSet` wrapper);
  - why the CLI's 13 `multi_thread` tests need it;
  - that Tauri async commands require `Send` futures (the reason for S1's
    client thread).

  Output: the list, plus any corrections to this proposal.
- **S1 · Native goes single-threaded; the `Send`s die.** Natively only,
  with no behavior change, so the runtime model is proven before the WASM
  work builds on it:
  - drop `Send`/`Sync` from every port;
  - the core's three spawns become `spawn_local`;
  - the CLI runs current-thread tokio plus a `LocalSet`;
  - the test kit gets a `LocalSet` wrapper for tests that open a `Client`;
  - the Tauri shell owns the `Client` on one dedicated client thread, and
    commands forward over a channel and await a oneshot.

  The existing suites, the e2e tests, and an app smoke run are the
  regression net.
- **S2 · `Client` compiles and runs on wasm32.** Add clock, RNG, and spawn
  adapters for the browser, and cfg-gate the native-only edges. CI builds
  the client for wasm (build plus clippy), so a new `std::fs` in the core
  fails loudly. Retire `web/spike`.
- **S3 · IndexedDB `Store`.** It passes the existing `store_contract!`
  suite, with the test harness chosen as above.
- **S4 · Browser keystore.** Store the key in IndexedDB, request
  `storage.persist()`, and report clearly in the UI when persistence was
  denied.

### Phase B: the app runs in a browser

- **S5 · Extract the command layer.** Move it from `src-tauri/src/lib.rs`
  into a shared crate behind the edge port, as one `dispatch` running on
  the client thread that S1 introduced. Tauri becomes a thin forwarder,
  with no behavior change. This is the largest slice and may split by
  command group.
- **S6 · Web shell.** The UI's `invoke` calls `dispatch` in-process, with
  subscriptions via `spawn_local`, notifications via the Notification API
  while the app is open, and the periodic refresh. Add a build script
  producing `app/dist-web/`.
- **S7 · PWA packaging.** Manifest, icons, and a service worker that
  caches the app shell, so the app works offline and is installable.

### Phase C: in friends' hands

- **S8 · Hosting guide and live run.** The PWA bundle ships as a release
  artifact, with a copy-paste guide for serving it from any HTTPS static
  host. One example co-hosts it with a relay behind a single reverse
  proxy, on separate hostnames or paths. The live run is a browser ↔ Android conversation, text and
  image, through the home relay, including a pairing of browser and phone
  as sibling devices.

## Docs this will touch

- **New ADR:** the browser client as second shell. It supersedes ADR
  0001's deferral and records the app-host trust role and the
  one-identity-per-origin consequence.
- **ADR 0003:** a note that a browser-reachable relay needs a proxied
  HTTPS `relay_url`.
- **SPEC:** update the §11 client-scope row and the relay paragraph's
  "a browser client needs a domain + cert, post-MVP" sentence.
- **`docs/design/client-core.md`:** add the PWA edge to the shape diagram;
  update DEV-SETUP §2.

## Follow-ups (not this project)

- **Web Push:** a VAPID sender on the relay, plus a push-subscription wire
  message (a SPEC change), sending content-free wakes. On iOS this needs
  the app installed to the home screen.
- Camera QR scanning.
- Keystore at-rest encryption, shared with native.
