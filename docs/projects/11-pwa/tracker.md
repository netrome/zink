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
   a browser keystore, plus clock, RNG, and spawn.
3. The Tauri command layer (`app/src-tauri/src/lib.rs`, about 2k lines and
   43 commands) moves into a shared crate, so both shells call one
   implementation. The UI's single seam (`app/ui/src/invoke.rs`) gets a
   second backend that calls it in-process.
4. PWA packaging (manifest, shell-caching service worker, icons) and a
   hosting story where a relay operator can also serve the app.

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
| `Send` bounds on ports | Every transport and store port returns `+ Send` futures, while browser handles (IndexedDB, JS promises) are `!Send`. **Keep the ports unchanged**: wasm32 is single-threaded, so the browser adapters wrap their JS handles in a `Send` shim, confined to `adapters/` with the soundness argument written once. The alternative, cfg-relaxing `Send` across the core, spreads `cfg` through every signature. Project 9 left this for the PWA project to settle; settle it in S1. |
| Who serves the app | The **app host is a trusted role**, distinct from the relay role even when one operator runs both: whoever serves the JS can exfiltrate keys, just as whoever builds the APK can. Tenet 5 constrains *relays*; co-hosting the app is an operator choice, and the docs must say plainly what it trusts. Recorded in the new ADR. |
| How a relay serves the app | **Reverse proxy, no relay code.** The browser already requires TLS in front of the relay, so one origin serves both: `/relay*` and the iroh-relay probes go to `--relay-port`, everything else is static files from the released PWA bundle. The relay binary gains nothing (dependency discipline). Revisit a built-in `--serve-app <dir>` only if proxy setup proves to be the real barrier. |
| TLS for relays | **Terminated by the operator's reverse proxy**, as on the home relay today. ADR 0003's `tls: None` stays true of the binary; the ADR gains a note that a browser-reachable relay needs a proxied `https://` `relay_url`. Trust still rests on iroh keys, never on the webPKI cert. |
| Command-layer sharing | **Extract into a shared crate** (e.g. `app/commands`), generic over a small edge port for what differs between shells: emit event, show notification, spawn. Duplicating the command layer is rejected outright, because two copies would drift on every UI slice. |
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
  `keystore.rs`/`state.rs`, spawn and `std::time` sites, the native-only
  `iroh-relay` `test-utils` edge in `net.rs`, and `Send`. Confirm
  `iroh-blobs` 0.103 works on wasm with a memory store. Output: the list,
  plus any corrections to this proposal.
- **S1 · `Client` compiles and runs on wasm32.** Add clock, RNG, and spawn
  adapters for the browser, settle the `Send` decision, and cfg-gate the
  native-only edges. CI builds the client for wasm (build plus clippy), so
  a new `std::fs` in the core fails loudly. Retire `web/spike`.
- **S2 · IndexedDB `Store`.** It passes the existing `store_contract!`
  suite, with the test harness chosen as above.
- **S3 · Browser keystore.** Store the key in IndexedDB, request
  `storage.persist()`, and report clearly in the UI when persistence was
  denied.

### Phase B: the app runs in a browser

- **S4 · Extract the command layer.** Move it from `src-tauri/src/lib.rs`
  into a shared crate behind the edge port. Tauri becomes a thin adapter,
  with no behavior change. This is the largest slice and may split by
  command group.
- **S5 · Web shell.** The UI's `invoke` dispatches to the commands
  in-process, with subscriptions via `spawn_local`, notifications via the
  Notification API while the app is open, and the periodic refresh. Add a
  build script producing `app/dist-web/`.
- **S6 · PWA packaging.** Manifest, icons, and a service worker that
  caches the app shell, so the app works offline and is installable.

### Phase C: in friends' hands

- **S7 · Hosting guide and live run.** A copy-paste reverse-proxy recipe
  serving relay and PWA on one origin, plus the PWA bundle as a release
  artifact. The live run is a browser ↔ Android conversation, text and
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
- Built-in `--serve-app` on the relay, if the proxy recipe proves too
  high a bar.
