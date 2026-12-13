# PWA: the browser client, as a second shell over the same core

> **Status: ✅ done — closed 2026-12-13** (started 2026-11-28). The web
> app is live at `app.zink.blankfors.se` beside the relay at
> `zink.blankfors.se`, and a live run on real devices passed. Durable
> decisions are in ADR 0005; hosting is DEV-SETUP §6. Trigger: zink is fun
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

**The PWA is the try-it-out door, not the flagship.** It exists so a
friend can open a link and chat; the native app stays the client to
graduate to (true p2p, durable keys, wake-up). Choices below lean on
that: a lost browser identity is an accepted cost, and hardening that
only matters for a long-lived web client is deferred. zink is also still
pre-compatibility: stored formats and deployed relays may change freely,
with no migrations.

The work is mostly plumbing:

1. A browser can reach a mailbox at all: the relay homes its mailbox
   endpoint on its own embedded iroh relay server, and the client carries
   a relay's `relay_url` into every mailbox dial. Neither is true today.
2. `zink-client`'s `client` module compiles and runs on `wasm32`. Today
   everything but the A6 spike is `cfg(not(target_family = "wasm"))`.
3. Browser adapters behind the existing ports: an IndexedDB `Store` and
   a browser keystore, plus clock and RNG. The ports keep their `Send`
   bounds; the browser adapters bridge the few non-`Send` futures.
4. The Tauri command layer (`app/src-tauri/src/lib.rs`, about 2k lines and
   43 commands) moves into a shared crate, so both shells call one
   implementation. The UI's single seam (`app/ui/src/invoke.rs`) gets a
   second backend that calls it in-process.
5. PWA packaging (manifest, shell-caching service worker, icons). The app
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
  In practice a browser user can message only contacts whose relays run
  the S1 build behind an `https://` URL.
- **One live instance per origin.** Two tabs (or a tab plus the installed
  app) would be two endpoints with one key fighting over the home-relay
  connection, and two writers on one store. The shell takes a Web Locks
  lock at start; a second instance shows "zink is open elsewhere" and
  does not open a `Client`.
- **Serves only while open.** History, who-is, and re-wrap answers come
  from the tab; when it's closed the browser device is offline, and that
  is already a modelled state.
- **One identity per origin.** IndexedDB is origin-scoped, so the same
  person using the app from two origins is **two devices**. That fits the
  model: the existing pairing flow (`recognize_device`) links them, and no
  new identity concept is needed.
- **Evictable storage.** The browser may drop the keystore; Safari in
  particular clears a site's storage after about a week without use
  unless the app is installed to the home screen. Mitigations: ask for
  `navigator.storage.persist()`, prompt to install, and make device
  pairing the recovery path (a recognized sibling re-wraps the backlog).
  A browser-only user with no sibling who gets evicted starts over with a
  new key. **Accepted**: this is the try-out client, and the answer to
  "I want to keep this identity" is the native app. No new backup
  primitive.

## Decisions to scope

| Decision | Proposed resolution |
|---|---|
| `Send` bounds on ports | **Resolved 2026-11-28: keep them.** The ports and the native runtime stay exactly as shipped. Measured on wasm32 (iroh 1.0.2, iroh-blobs 0.103): iroh's bind, connect, stream, and router futures and `n0_future`'s sleep are already `Send`; only iroh-blobs' fetch/push/observe futures and JS promise futures (IndexedDB) are not. The browser adapters bridge those by running them on a local task and awaiting its handle (`n0_future::task::spawn(fut).await`, whose handle is `Send`): no `unsafe` in zink, no new dependency, no `cfg`-split port signatures. The bounds are nominal in a browser (there is one thread); the cost is one task hop per store or blob operation. Rejected: dropping `Send` everywhere, which would move the shipped native app onto a single-threaded runtime (blocking `FsStore` and image crypto stalling iroh, a Tauri client thread, a `LocalSet` around every client test) to solve a problem two adapters can absorb. |
| Mailbox reachability | A mailbox is dialed **by key with the relay's URL as a hint**, the same way a peer is. The relay homes its mailbox endpoint on its own embedded relay server (loopback URL). In the client, every mailbox dial path takes a typed `RelayEntry` and the adapter builds the peer from both fields: the socket from `mailbox`, the relay hint from `relay_url`. **A relay's identity stays its mailbox dial string**: the outbox ledger key, relay health, drain failures and the app's subscription set all compare on it, so a record gaining or changing a URL is still the same relay. (Passing the `mailbox#relay_url` spec string around instead was rejected for that reason: outbox reconciliation would have released a pending delivery as owed to a stranger.) The ledger stores the spec and reconciliation refreshes the URL from the current record. Native keeps dialing the socket directly and gains the relay path as a fallback. No wire change: `RelayEntry` already carries both. |
| Who serves the app | The **app host is a trusted role**, separate from the relay role, and trusted **more than an APK builder**: an APK is trusted once at install, the host on every page load, and it can serve one user different code at any time. Tenet 5 constrains *relays*; the app host is a different party, even when one person happens to run both, and the docs must say plainly what it trusts. One more reason native is the client to graduate to. Recorded in the new ADR. |
| App hosting | **Resolved 2026-11-28: the app is detached from relays.** It is a plain static bundle (HTML, WASM, JS, manifest, service worker) that any HTTPS static host can serve. The relay neither serves nor knows about it, and the app has no privileged relay: it dials whatever relays the user's profile and contacts name. Hosting it next to a relay behind the same reverse proxy is a deployment choice, not a feature. |
| TLS for relays | **Terminated by the operator's reverse proxy**, as on the home relay today. ADR 0003's `tls: None` stays true of the binary; the ADR gains a note that a browser-reachable relay needs a proxied `https://` `relay_url`. Trust still rests on iroh keys, never on the webPKI cert. |
| Command-layer sharing | **Extract into a shared crate** (e.g. `app/commands`) of typed async functions, one per command, generic over a small edge port for what differs between shells: emit event, show notification, window focus. Tauri keeps its `#[tauri::command]` functions as thin forwarders; the web shell maps the UI's command names onto the same functions and runs them via `spawn_local`. Duplicating the command layer is rejected outright, because two copies would drift on every UI slice. |
| Onboarding a friend | **One artifact carries everything: the inviter's contact record.** It already names the inviter's relays, so a new user who scans it, or opens an invite link holding it, is offered those relays as their own home relays in the same step (S9), then has the inviter as a first contact. The invite link is the same record in a URL fragment (`https://<app>/#ZINK:…`), which the browser never sends to the app host (S10). Adopting is client policy and always a confirmed choice; no wire change. Starting simple: offered only to a user with no home relay yet, and no "don't share my relay" switch, because a record must name its relays to be reachable at all. Who may actually register stays the relay's call (its allow-list), and a refusal already surfaces as such. |
| Keystore at rest | **Parity with native**: plaintext in IndexedDB, as native is a plaintext file today. At-rest encryption remains the keystore follow-up for both shells. |
| Testing browser adapters | **Resolved in S3: `wasm-bindgen-test` in headless Chromium**, one new wasm-only dev-dependency plus Chromium and chromedriver in the Nix dev shell. Core logic stays covered natively on doubles; the browser tier runs only what a browser alone can prove: the store contract against the IndexedDB adapter, and the client end to end against a real relay. Node with an IndexedDB shim was rejected: it would test the shim. |
| QR scanning | **Camera scanning is in scope** (S7): adding a friend is the first thing a new user does. The camera is `getUserMedia`; decoding needs a bundled decoder, because the built-in `BarcodeDetector` is missing on iOS Safari, Firefox, and most desktop Chrome (to confirm on devices). So a pure-Rust decoder, `rqrr`, is compiled into the web build of the UI: one new dependency, justified by there being no platform decoder on the phones we most want to onboard. Pasting the `ZINK:` code stays as the fallback. |

## Constraints fixed by canon

- No plaintext through a relay and no content in a push. The service
  worker caches the app shell only; **service-worker decryption stays
  deferred**.
- Tauri behavior is unchanged by the command-layer extraction: the
  native app is the regression net, and the e2e and app tests keep
  passing untouched.
- No protocol change is expected. `RelayEntry.relay_url` already carries
  the URL a browser needs. If scoping finds otherwise, it becomes a SPEC
  §11 proposal first. The relay *binary* does change (S1), so operators
  redeploy. An outbox entry's first line grows from the mailbox dial
  string to the relay spec; older entries still parse (no URL).
- No Web Push, gossip, or new wake-up path. "Usable while open" is the
  whole bar.

## Slices (draft)

### Phase A: the core runs in a browser

- **S0 · Spike: lift the gates.** ✅ 2026-11-28, in a scratch copy (no
  product code changed). With the `cfg` gates removed, the whole client
  builds for `wasm32-unknown-unknown` after two changes, and the same
  changes pass the native client and CLI suites unmodified:
  - `iroh-blobs` takes `default-features = false`. Its default `fs-store`
    pulls tokio's `net` (mio), which does not build on wasm; the client
    only ever uses the memory store. With that, the native-only
    dependency table can become unconditional.
  - `PushBlob::push` and `FetchBlob::fetch` in the iroh adapter are the
    only two `Send` errors; the local-task bridge fixes both, with no
    `cfg` split.

  **The compiler finds nothing else, because the remaining blockers
  compile and fail only when run.** Probed as wasm under Node 22:

  | Site (non-test) | On wasm |
  |---|---|
  | `std::fs` in `keystore.rs`, `adapters/fs_store.rs` | every call returns `Unsupported` |
  | `std::process::id()` in `adapters/fs_store.rs` | panics |
  | `Instant::now()`, `SystemTime::now()` in `adapters/system_clock.rs` | panic |
  | three `tokio::spawn`s in `adapters/iroh.rs` | panic (no runtime), so `IrohTransport::bind` panics |

  Everything else is already clean: `state.rs` has no `std::fs` (it only
  names `FsStore` as its default store), `SystemRng` works as is, the
  serve loop already spawns through `n0_future`, and the `iroh-relay`
  `test-utils` edge builds. `sync_address` returns an error on wasm (no
  socket), which is correct.

  **It runs.** With the three spawns swapped to `n0_future::task::spawn`,
  the real `IrohTransport`, as wasm under Node, bound, dialed the
  production relay's mailbox by key through `https://zink.blankfors.se`,
  registered, pushed a 40 KB blob to its cache and fetched it back
  identical — the bridge and the mailbox path together. `iroh-blobs`'
  memory store keeps a tagged blob and its GC timer collects it once the
  tag drops. The same holds in a real browser: since S3 the smoke runs
  in headless Chromium, blob round-trip included.
- **S1 · Mailboxes reachable by key.** Native only, so it is proven
  before the WASM work builds on it:
  - [x] `zink-relay` homes its mailbox endpoint on its embedded relay
    server (`net::home_on_embedded_relay`). Pinned by a test that reaches
    the mailbox with no socket address, naming the relay server by a
    different URL than the endpoint homed on: the server routes by key,
    so the operator's public URL and the loopback one are interchangeable.
  - [x] mailbox dials (deposit, drain, subscribe, register, blob push/fetch)
    carry the relay URL as a hint: the dial paths take a `RelayEntry`
    (`Contact.relays`, `home_relays()`, `recv`, `subscribe` and
    `Received.relay` moved from strings), and the outbox ledger stores
    the spec, keyed by mailbox. Pinned by
    `flush__should_keep_the_debt_when_the_same_relay_gains_a_relay_url`.
  - [x] a real-network smoke
    (`walking_skeleton__should_deliver_through_a_mailbox_reachable_only_by_relay_url`)
    registers, deposits and drains through a mailbox whose socket is dead,
    relay URL only.
  - [x] live run, 2026-11-28, against the deployed relay behind its
    Caddy proxy (`https://zink.blankfors.se`): the A6 spike page
    registered a mailbox from a browser, and two CLI clients given a dead
    mailbox socket deposited and drained through the URL alone.

  Done when the A6 spike page registers against the real `zink-relay`
  binary behind an HTTPS reverse proxy. ✅

  Follow-up: `zink-relay` prints its spec with the `http://<ip>:<port>`
  relay URL, so a browser-reachable relay's spec has to be edited by hand
  to the proxied `https://` one. A flag for the public URL it prints (and
  puts in its QR) belongs with S11.
- **S2 · `Client` compiles and runs on wasm32.** ✅ 2026-11-28.
  - [x] The whole crate builds for wasm32; only `keystore` (a key file),
    `adapters/fs_store` and the `open*` constructors over them are
    native-only. `Client::open_on(device, store, config)` is the
    constructor for an edge that holds its own key and store.
  - [x] One clock for both targets: the `Clock` port's `Instant` is
    `n0_future::time::Instant`, and `SystemClock` reads `n0_future::time`
    (no separate browser clock adapter was needed).
  - [x] In the iroh adapter the three `tokio::spawn`s are
    `n0_future::task::spawn`, and blob push/fetch run on a task whose
    handle crosses the port (`on_local_task`). `iroh-blobs` dropped its
    default features.
  - [x] Guard: `crates/zink-client/clippy.toml` lists the calls that
    compile for wasm32 but fail when run; `lib.rs` denies them on the wasm
    target only. It has to be judged there: natively `n0_future`'s spawn
    and clock *are* tokio's and `std`'s, the very paths it bans.
  - [x] `web/smoke/run.sh` runs the guard and then the client as wasm
    against a real `zink-relay`, reached by relay URL only: register, send
    text plus a 48 KiB image, reopen on the same store, drain, fetch the
    image. (Under Node at first; in headless Chromium since S3.) The
    per-slice checklist in `AGENTS.md` runs it when `zink-client` is
    touched.
  - [x] `web/spike`, `spike.rs` and the relay's `browser_spike` example
    are retired; the smoke replaces them.
- **S3 · IndexedDB `Store`.** ✅ 2026-11-28.
  - [x] `adapters/idb_store` (`IdbStore`, wasm-only, the default store
    there): one database, one object store, each key under its
    `/`-joined path; `list` is a key-range query. The handle is not
    `Send`, so one task owns the database and the store is a channel to
    it. "A key is a value or a directory, never both" is decided inside
    the write's own transaction, with no await between check and write.
    Direct `web-sys`/`js-sys` (already in the tree via iroh); no
    IndexedDB wrapper crate.
  - [x] Harness: **`wasm-bindgen-test` in headless Chromium**
    (`crates/zink-client/tests/browser.rs`, run by `web/smoke/run.sh`).
    It runs the 12 `store_contract` clauses against `IdbStore`, a
    reopen check, and the client smoke — now on IndexedDB. The checks
    live in the crate behind a `browser-checks` feature
    (`browser_checks.rs`), since the contract clauses are crate-private.
    Chromium and chromedriver replaced Node in the dev shell; the
    in-memory store and the Node runner from S2 are gone.
  - [x] `TestStore` suspends once per operation. The suite itself stayed
    green, because no test overlapped two updates; reading `ClientState`
    for read-modify-write found four append-style updates that lose one
    of two overlapping writers (`add_acks`, `add_lens_applied`,
    `add_lens_channel`, `dismiss_key`). They now hold one update lock;
    two new tests fail without it. Not covered: multi-key moves
    (`replace_contact`, `move_person_member`) and read-modify-write
    above `ClientState`, in `Client` — those are single user acts.
  - [x] Measured, 2000 messages in headless Chromium (debug build):
    write 816 ms, **load 269 ms** (one read per message), list
    conversations 9 ms. No batching needed; a budget test (load under
    2 s, list under 500 ms) is the tripwire. A slow phone will be several
    times slower, so this wants re-measuring on a device in S11.
- **S4 · Browser keystore.** ✅ 2026-11-28.
  - [x] `browser_keystore` (wasm-only): the hex seed in an IndexedDB
    database of its own, same format as the native key file. `load` and
    `load_or_create`; a stored value that is not a seed is an error,
    never a panic and never a silently replaced key.
  - [x] `Client::open_or_create(name)` on wasm, same name and signature
    as native: the key in database `name`, the state in `<name>.state`,
    as natively they are `<key-file>` and `<key-file>.state/`. Clearing
    state never touches identity.
  - [x] `persistence()` and `request_persistence()` wrap
    `navigator.storage.persisted()` / `.persist()` and answer `Granted`,
    `Denied` or `Unsupported`. The lib only reports.
  - [x] Browser tier: key round-trip, the two error cases, a reload
    (same device, same profile), and the persistence answer.

  Moved to S6, where there is a UI: showing a denied or unsupported
  answer, and choosing when to ask (some browsers prompt, so from a user
  gesture). `load_or_create` is check-then-create; the single-instance
  lock in S6 is what makes that safe across tabs.

### Phase B: the app runs in a browser

- **S5 · Extract the command layer.** ✅ 2026-11-28.
  - [x] `app/commands` (`zink-app-commands`): `Commands<E>` holds the one
    client and the subscription/notification dedup state; all 44
    commands are typed methods with the names, arguments and return
    types they had. It builds for native and wasm32.
  - [x] The edge is three one-capability traits: `Emit` (messages
    changed), `Notify` (show a notification; is the user already
    looking), `Locate` (where the device key lives). Spawning and wall
    time come from `n0_future`, which exists on both targets.
  - [x] `app/src-tauri` is the Tauri shell: `TauriEdge`, one forwarding
    `#[tauri::command]` per command, diagnostics, startup. 2016 lines
    became 495. Its direct dependencies on `zink-client`,
    `zink-protocol`, `qrcode` and `data-encoding` moved with the code.
  - [x] Moved by script, not by hand: a check comparing all 65 function
    bodies against the previous commit found them identical apart from
    the planned substitutions (the edge calls, the spawn, the clock) and
    two `rustfmt` reflows. The client bootstrap, subscription loop and
    notification policy were rewritten onto the edge traits by hand.
  - One behavior difference: the diagnostic heartbeat uses native timers,
    so it stays in the Tauri shell and now starts at process start rather
    than on the first command.

  Verified by compiling: the shared crate natively and for wasm32, and
  the Tauri shell in the `.#desktop` dev shell. **Not run**: the app has
  no tests of its own and this machine has no display, so the regression
  net named in the constraints is a manual run of the desktop or Android
  app.
- **S6 · Web shell.** ✅ 2026-11-28.
  - [x] The web shell is the UI built with feature `web`
    (`app/ui/src/web.rs`): the command layer and client are linked into
    the same wasm module and `invoke` calls them in-process. The UI code
    above `invoke` is unchanged. `app/ui/build-web.sh` produces
    `app/dist-web/`, a static bundle (wasm 10 MB, 2.8 MB gzipped).
  - [x] `Commands::dispatch(name, json)` in `app/commands` routes all 44
    commands by name, with the argument and result shapes Tauri's IPC
    carries. Four native tests.
  - [x] `WebEdge`: events to the UI's registered handler; notifications
    through the Notification API when permitted and the page is not
    focused; the key in database `zink`, state in `zink.state`.
    Subscriptions, direct delivery and the 60 s refresh are the shared
    code, unchanged.
  - [x] One live instance per origin: a Web Lock taken at start, before
    anything opens a client or creates a key. A second tab shows "zink is
    open elsewhere". A browser without Web Locks proceeds unguarded.
  - [x] The Me screen says when the browser may evict zink's data and
    offers to ask it not to; it says so again, with what to do, when the
    browser declines. Notification permission is asked from the same
    place. Both wait for a click.
  - [x] `web/e2e/run.sh` (headless Chromium over WebDriver): two browser
    profiles set up on a real relay, add each other, exchange a message
    each way without a reload, and a second tab stands down. Not part of
    the per-slice checklist; it needs `python3`, which the dev shell does
    not provide.
  - [x] The app crates are their own workspace roots, so they build in
    place from a worktree nested in another checkout. `web/smoke/run.sh`
    now also tests `app/commands` and checks the web build of the UI.
  - [x] ADR 0005 written; SPEC §11's client-scope row, the two SPEC
    sentences about the browser client, ADR 0001's status and a note in
    ADR 0003 updated.

  Left for later slices or follow-ups:
  - The dispatcher's route list and Tauri's forwarders are two lists of
    the same 44 names. Nothing ties them together but the end-to-end run.
  - Bundle size: no `wasm-opt` pass yet.
  Fixed alongside: the onboarding's last step ("you're all set — this is
  your code") was replaced by the chat list as soon as the reloaded state
  reported a profile. A state reload now only raises the takeover; leaving
  the last step ends it. Shared UI, so the native app gets the same fix;
  the end-to-end run reads the code off that step.
- **S7 · Camera QR scanning.** ✅ 2026-12-13.
  - [x] The web shell answers the UI's `plugin:barcode-scanner|…`
    commands (`request_permissions`, `scan`, `cancel`) with the plugin's
    result shapes (`app/ui/src/web/scan.rs`), so the three scan screens
    are unchanged. The camera is `getUserMedia` (back camera preferred) in
    a `<video>` over the page, under the UI's existing cancel overlay;
    every 150 ms a frame goes through a canvas (long side capped at 1280)
    to the decoder. The camera is turned off and the preview removed
    however the scan ends.
  - [x] Decoder: `rqrr` 0.10 without default features, in the web build
    only. The web bundle is 10.4 MB, 2.9 MB gzipped.
  - [x] Refusals name the cause and point at the paste box: no HTTPS, no
    camera, access refused, camera busy. A cancel is silent.
  - [x] Scanner tests run in headless Chromium (`cargo test --target
    wasm32-unknown-unknown --features web` in `app/ui`, now part of
    `web/smoke/run.sh`): a contact-record-sized code read back, the same
    washed out at three pixels a module, a picture with no code, and the
    frame arithmetic. Six tests.
  - [x] `web/e2e/run.sh`: bob adds alice by scanning. Chromium plays a
    video file as his camera, and the file is a picture of the code
    alice's page drew. A scan that sees no code runs until cancelled and
    leaves no error and no preview behind.
  - [x] A real `ZINK:` code read by a phone's camera in its browser, on
    the live host (the S11 run). One phone; not a survey of iOS Safari
    and Android Chrome. If the bundled decoder proves flaky somewhere,
    use `BarcodeDetector` where present and the bundled one elsewhere.
- **S8 · PWA packaging.** ✅ 2026-12-13.
  - [x] `app/web/`: the manifest (standalone, the Tauri app's icon at 192
    and 512, also offered as maskable), the head lines the web build adds
    to the shared `index.html`, and `sw.js`.
  - [x] `app/ui/build-web.sh` writes the bundle's file list and a hash of
    its contents into `sw.js`. Any change to any file is a new worker,
    byte for byte; an unchanged build is the same worker.
  - [x] The worker downloads a version whole (past the HTTP cache) into
    its own cache, serves the app only from that copy, and deletes other
    versions' copies once it is the one in use. Requests to other origins
    are not touched.
  - [x] Updates: a new version takes over **on the launch after it has
    downloaded**, never under a running app. At start, before the
    instance lock, the page asks a waiting worker to take over and
    reloads into it (`app/ui/src/web/boot.js`, linked by wasm-bindgen).
    So a deploy reaches a user on their second launch after it, sooner
    only if the download finished while they were not looking.
  - [x] Notifications go through the worker's registration, which is what
    Android Chrome requires; a tap brings the app forward or opens it. A
    browser without service workers still gets page notifications.
  - [x] `web/e2e/run.sh` now serves a copy of the bundle and checks: the
    worker holds every file; a notification asked for the app's way is
    shown by the worker; after a redeploy the next launch still runs the
    old version and the one after it the new, with the old copy gone; the
    app starts and shows its chats with the host killed.
  - [x] ADR 0005: installing does not pin the code — the host can still
    replace it at any launch.

  Not done here:
  - No in-app "install me" button. Browsers offer installing on their
    own (Chrome's menu and prompt, Safari's share sheet); the Me screen's
    storage notice already says installing helps.
  - Not seen on a phone: the installed look (icon, splash, status bar
    colour) and Android notifications, which headless Chromium cannot
    show. Part of the S11 live run.
  - `index.html` asks for `/favicon.svg` from the host's root, so the
    tab icon is missing when the app is served from a sub-path. Everything
    else is relative.

### Phase C: in friends' hands

- **S9 · Adopt a contact's relays.** ✅ 2026-12-13. Both shells, in the
  shared command layer; no wire change.
  - [x] `Client::register_at(relays)` asks any relays for a mailbox and
    answers per relay; `register_at_home_relays` is that, all-or-error,
    over the home relays. A relay can now be tried before it is saved.
  - [x] `preview_contact` carries `adoptable_relays` (spec and a readable
    label each): the record's relays, for a new person, while this device
    has no home relay. Empty otherwise, so a user with a relay sees no
    offer.
  - [x] New command `request_mailboxes(payload)`: registers at the
    record's relays and returns the specs that granted a mailbox and a
    line for each that did not (refused, or unreachable from this
    device). It saves nothing; saving stays `set_profile`'s.
  - [x] Onboarding's relay step takes a friend's code, scanned or pasted,
    where it used to turn one away: "start on alice's relay?" with **use
    their relay** / **no thanks**. Granted relays are staged like typed
    ones (and removable); the friend is added as the first contact at
    finish whatever the relays said, and the last step says so.
  - [x] People: adding a new person with no home relay shows the same
    offer as a card (**add, and use their relay** / **just add**). A
    refusal is reported with the add, and the contact is added.
  - [x] The status line now shows during onboarding. It was rendered only
    in the app shell, so setup's own errors ("choose a name first") were
    never seen.
  - [x] Tests: per-relay outcomes with one relay refusing (client); the
    offer made to a device with no relay (command layer). End to end, a
    second relay with an empty allow-list: bob sets up by scanning
    alice's code, is let in by one relay and told the other refused,
    keeps only the first, and has alice as a contact; alice, who has
    relays, adds bob with no offer shown.

  Not covered by a run: the People card (it needs a user with a name and
  no relay, which only removing every relay on the Me screen produces).
  Noticed, not changed: a relay typed in by hand is still saved without
  being asked first, so a refusal there surfaces only later, on receive.
- **S10 · Invite link.** ✅ 2026-12-13. UI only: no command, DTO or wire
  change.
  - [x] The web shell reads a `#ZINK:…` fragment once it is the live
    instance, and again whenever the address changes under a running app,
    and clears it from the address bar. A tab that stands down as the
    second instance leaves the link in place for a reload.
  - [x] A new user's setup takes the code as if scanned on the relay step
    (S9): the name step says "alice will be your first contact", the relay
    step offers her relays, and she is added at finish.
  - [x] A user already set up lands on People with a confirm card ("add
    bob?"). A code from a link always asks first, where a scanned or
    pasted one for a new person is added at once: any page can make such a
    link. The card is S9's, which now also stands without a relay offer.
  - [x] The Me screen shows the invite link under the code, with **copy
    invite link**. The text stays visible in case the clipboard is
    refused.
  - [x] The web shell builds the link from its own address. The native
    app asks for a web app's address on the Me screen (optional, kept in
    the webview's `localStorage` as a setting of that install's UI) and
    shows no link without one.
  - [x] Tests, in a browser: the link's shape and what is refused as a web
    app address; which fragments count as an invite. End to end: carol
    opens alice's link in a fresh browser, sets up on alice's relay and has
    alice as a contact; then opens bob's link in the running app, is asked,
    and adds him. The address bar is bare after each.

  Not covered by a run: the native app's address setting and its copy
  button (compiled and linted only). Noticed, not changed: a newcomer who
  arrives by link gets the inviter as a contact at finish with no way to
  decline short of abandoning setup, the same as after scanning a friend's
  code there.
- **S11 · Hosting guide and live run.** ✅ 2026-12-13.
  - [x] `zink-relay --public-url <url>`: the relay spec and its QR name
    that URL instead of `http://<ip>:<relay-port>`, so a proxied relay's
    spec no longer needs editing by hand. A bare `http(s)://` address
    only. When clients given the URL would look for address discovery on
    a UDP port the relay is not answering on, startup says so and names
    both ports.
  - [x] The hosting guide is DEV-SETUP §6: the bundle as a release
    tarball, the relay's flags and ports, a Caddy config with app and
    relay on one hostname (the app under `/app/`) and one with a hostname
    each, two `curl` checks, and the allow-list note.
  - [x] The flake has a `zink-web` package: the bundle as a store path,
    built by the same `build-web.sh`, for a NixOS host to serve.
  - [x] The bundle works from a sub-path: the tab icon was the one file
    asked for from the host's root. The end-to-end run now serves the app
    from `/app/`.
  - [x] A newcomer whom a relay turned away is shown this device's key on
    the relay step. Without it the allow-list note could not be followed:
    the key was only on the Me screen, which setup comes before.
  - [x] Tests: the spec with and without a public URL, what the flag
    refuses, the discovery port clients derive (relay binary). Once, by
    hand: the guide's one-hostname Caddy config on loopback, the relay
    started with `--public-url`, and the end-to-end run through it with
    the spec the relay printed, as far as the invite-link checks.
  - [x] **Live run** (real devices, the live host):
    - [x] The app served over HTTPS from zep's NixOS config (the flake's
      `zink-web` package behind Caddy, on a hostname of its own); the
      relay restarted with `--public-url`.
    - [x] A newcomer joined from an invite link.
    - [x] Conversations browser ↔ browser, browser ↔ phone and
      browser ↔ laptop.
    - [x] Camera scan in a phone browser (S7).

    Found by the run: a relay added with an `http://` URL is accepted by
    the web app and then never reached, because a page served over HTTPS
    may not connect to it. Messages sit at "sending…" with no error.
    Reproduced against the live host; with the `https://` URL the same
    two browsers (Chromium and Firefox) deliver both ways.

    Not reported from the run: an image in a browser conversation,
    browser and phone paired as sibling devices, the installed look and
    an Android notification (S8), and how a long conversation opens on a
    phone (S2 measured 269 ms for 2000 messages on a desktop).

  Not done here: no release exists yet with the tarball attached; the
  guide has the two commands. Not tried: forwarding 7842/udp to a relay
  kept on its old port, and any proxy other than Caddy.

## Docs this will touch

- **ADR 0005** (done with S6): the browser client as second shell. It
  supersedes ADR 0001's deferral and records the app-host trust role and
  the one-identity-per-origin consequence.
- **ADR 0003** (done with S6): a note that a browser-reachable relay
  needs a proxied HTTPS `relay_url`.
- **SPEC** (done with S6): the §11 client-scope row and the relay
  paragraph's sentence about what a browser client needs.
- **`docs/design/client-core.md`** (done): the shells and the shared
  command layer are in the shape diagram (S6); its wasm paragraph and
  DEV-SETUP §2 came with S2.
- **`docs/design/transport.md`:** mailbox dials carry the relay URL (done
  with S1, with the identity rule in `relay-lifecycle.md` §2); the
  `Send` bounds hold on wasm via the adapter bridge (done with S2, with
  an addendum to ADR 0004).
- **SPEC, shipped-relay paragraph:** the relay homes its own mailbox
  endpoint (done with S1).

## Follow-ups (not this project)

- **Refuse an `http://` relay in the web shell** at the point it is
  added, saying a browser needs the `https://` one. Today it fails
  silently (S11 live run).

- **Web Push:** a VAPID sender on the relay, plus a push-subscription wire
  message (a SPEC change), sending content-free wakes. On iOS this needs
  the app installed to the home screen.
- Keystore at-rest encryption, shared with native.
- A Content-Security-Policy for the web shell. With a plaintext key in
  IndexedDB, any script injection is a key theft; worth doing if the PWA
  outgrows its try-out role.
