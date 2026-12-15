# Design: Client Core (`zink-client`)

The shared client library, pinned just-in-time for slice C1. Downstream of
[SPEC.md](../SPEC.md) §8 and the Stage C pivot (native app first).

Status: **resolved for MVP.**

## Goal & shape

One library implements "being a zink client"; every frontend is a thin edge over it:

```
                          app/src-tauri (Tauri shell)   app/ui `web` (browser shell)
                                    └──────────┬──────────┘
zink-cli (args/printing)              app/commands          ← the command layer, shared
        └───────────────┬──────────────────────┘
                  crates/zink-client        ← keystore, contacts-of-sorts, conversation
                        │                     state, send/recv flows, blob push/fetch
                  crates/zink-protocol      ← pure core (unchanged)
```

- **Moves from `zink-cli`:** keystore load/create, `ClientState` (participants →
  conversation, envelope storage, DAG rebuild), dial-string parsing, endpoint/
  connection handling, mailbox round-trips, deposit-with-retry, blob push (observe-
  confirmed) and fetch+decrypt, the send/recv flows.
- **Stays in `zink-cli`:** arg parsing, output formatting, writing fetched blobs to
  files. The CLI keeps its exact observable behavior — the existing e2e tests are the
  regression net for the whole lift.
- **Stays out entirely:** protocol logic (already in `zink-protocol`), UI, policy
  that C2+ will add (contact naming, trust).

## API sketch

A `Client` owns the device key, one iroh endpoint, and the on-disk state:

```rust
Client::open(key_path)                        // load key (CLI keygen creates it)
Client::open_with(key_path, ClientConfig)     // …with edge-injected tuning (e.g. the
                                              // relay connect deadline; the CLI maps
                                              // ZINK_CONNECT_TIMEOUT_MS onto it so the
                                              // e2e suite's down-relay tests run fast)
Client::open_or_create(key_path)              // app: silent first-run key creation
client.send(&[Contact], Vec<u8>, Vec<BlobDraft>) -> SendReceipt  // seal → blobs to each
                                              // recipient device → blobs to the relays
                                              // still needed → direct → deposit (retry):
                                              // referent before reference, every hop
client.recv(&[relay]) -> RecvReport           // register → page-fetch → dedup by id →
                                              // open → remember → ack each page.
                                              // Best-effort PER RELAY (De6a): a relay
                                              // that can't be drained goes in
                                              // .failed and the rest still drain;
                                              // Err only when none could be reached
                                              // (first failure verbatim). Pre-De6a a
                                              // `?` let the first dead relay abort
                                              // the pass and hide healthy mail.
                                              // CONCURRENT per relay (De6d), so n
                                              // dead relays cost one deadline, not
                                              // n; the shared dedup set's insert is
                                              // the exactly-once point, and
                                              // join_all keeps the batch in relay
                                              // order. Same for deliver /
                                              // flush_outbox (chunked at 8, blob
                                              // bytes are held per in-flight entry)
                                              // / register_at_home_relays (still
                                              // all-or-error).
client.fetch_blob(&Received, &BlobHash) -> Vec<u8>              // cache, else the relay it
                                              // arrived through; verify + decrypt
// profile + contacts (C2): set_profile, my_record, add_contact, contacts,
// resolve_contact, register_at_home_relays
// contact identity = key overlap (D3a, multi-device.md §4): add_contact
// updates the one overlapping entry, only under its own petname (the
// explicit confirm) — ContactOverlap / AmbiguousOverlap otherwise;
// participant_labels(&[PublicKey]) dedups display labels per contact entry
// multi-device (D3b, multi-device.md §3/§6): recognize_device(record) —
// the one-way act (store key + record in devices/, sign the same-person-as
// vouch that my_record carries from now on); recognized_devices(). The
// sync gate serves recognized keys like self (only the vouched key — extra
// listed keys never widen it), and WhoIs serves recognized-device subjects
// (the mirror rule). One-way is receive-only: pulling needs the sibling's
// record, which recognizing back provides.
// send-to-self (D3c, multi-device.md §5): finish_send appends recognized
// devices to every send's signed recipients + relay fan-out (the sending
// device stays unlisted — self-wrap); send's conversation lookup tries the
// device-extended participant set first (post-pairing sends must not
// fork). own_keys() = self + recognized (edges filter "others" with it);
// own-device authorship legitimizes (has_contributing_contact) and
// siblings answer who_is/auto-queries — the fresh-device bootstrap.
// device_evidence(key) -> Vec<DeviceEvidence>: verified link tiers per
// contact ("P says this is their device" / mutually confirmed) — the
// popup's offer data; accept stays add_contact.
// re-wrap (D3d, multi-device.md §6): rewrap_backlog() pulls GetKeys from
// recognized devices for unopenable stored envelopes, verifies each wrap
// (ours + body opens) and appends it — ids never move; auto-triggered per
// touched conversation after every drain (free when no devices are
// recognized). Serve side answers recognized devices ONLY — narrower than
// the history gate; contacts get NotHeld.
// endorsements (D4a, web-of-trust.md §2/§3): vouch(petname)/unvouch —
// explicit acts; the vouch is served with every WhoIs answer about that
// subject (own claims only: attester IS the answering key, hop 1
// structural). Answers validate endorsements (valid_endorsements) and
// store them per responder in the learned store — a re-answer replaces
// wholesale, so unvouch propagates by absence. LearnedName gains
// endorsed_by; ranking: self-claimed names > endorsed-only, then
// revision, then agreement.
// fork views (D4d, web-of-trust.md §6): HistoryMessage.{crossed, merged}
// from ConversationDag::{crossed_in_flight, is_ancestor} — presentation
// data; the (logical, id) linear default is untouched (tenet 7).
// repudiation (D4b, web-of-trust.md §4/§5): repudiate(key) — signs the
// Negative above every claim of ours it must void, stores it as the
// current stance (one latest claim per subject in vouches/), publishes
// it in my_record, un-recognizes a repudiated sibling. disavowals(key)
// -> Vec<Disavowal>: every valid negative with WHO, `excludes` true only
// for own/same-person disavowals (the scoping ignores voiding — a voided
// link still scopes whose word counts); reply_contacts drops excluded
// keys into ReplyContacts.disavowed (the deliberate stop-include);
// explicit send-by-name is untouched — the manual override. link_tier
// and endorsed names honor the voiding rule at read time.
// stored history (C3a):
client.conversations() -> Vec<ConversationSummary>   // id, participant keys, count,
                                              // last timestamp — naming is the edge's
client.history(conversation) -> Vec<HistoryMessage>  // linearized; bodies opened per
                                              // message (self-wrap covers own sends).
                                              // .confirmed = recipient devices that
                                              // acked a durable store (De7) —
                                              // POSITIVE-ONLY: empty means no
                                              // confirmation, never "undelivered"
client.fetch_stored_blob(conversation, message, &BlobHash) -> Vec<u8>
                                              // cache, else own home relays (that's
                                              // where senders push blobs for us)
// replying (C3b; membership semantics from D2a, groups.md §2):
client.membership(conversation) -> BTreeSet<PublicKey> // heads-based — the current
                                              // participant set, a lens on the DAG
client.reply_contacts(conversation) -> ReplyContacts // membership minus me; routes
                                              // via contact OR learned records
                                              // (address, don't trust). Routeless
                                              // members stay recipients (sealed,
                                              // undelivered) + listed in `unknown`
client.send_in(conversation, &[Contact], Vec<u8>, Vec<BlobDraft>) -> SendReceipt
                                              // thread into a *given* conversation
                                              // (send-by-contacts uses the participant
                                              // index; this bypasses it)
// outbox (C4a, live-delivery.md §2): sends ledger per (message, relay) before
// any network work; one relay failing never aborts the others
// (SendReceipt.pending_relays; error only if NO relay took it — "queued");
client.flush_outbox() -> FlushReport          // idempotent re-deposit + re-push;
                                              // runs before sends and after recv;
                                              // HistoryMessage.pending flags the rest
// live delivery (C4b): one loop per relay, spawned by the edge (no runtime
// in the lib); connect → register → flush → drain → drain-per-nudge,
// reconnecting forever with jittered backoff; `on_new` per non-empty drain
client.subscribe(relay, on_new: FnMut(Vec<Received>)) -> never returns
// direct delivery (D5, direct-delivery.md): every send first tries to hand the
// envelope to each recipient device peer-to-peer on SYNC_ALPN (concurrent dials,
// budget per `direct_budget`: 3s with recent reachability evidence — a delivery
// taken/declined, or an inbound connection the router noted — 600ms when nothing
// is known, and NO dial for 60s after a failure, so an offline recipient never
// taxes a send — that last one PERSISTS (De6b, `unreachable.keys`), so a fresh
// process inherits it instead of re-paying the deadline; positive evidence
// deliberately does not); a durable `Stored` ack means that device's
// mailbox is skipped — a relay's deposit is skipped only when EVERY recipient it
// hosts acked and the message carries no blobs (SendReceipt.direct_recipients /
// .skipped_relays). Any failure = today's deposit. Receiving: the serving router
// accepts `Deliver` from the D0c serve set, verifies + stores + acks, then hands
// the batch to the edge's sink — a direct arrival produces no nudge, so this is
// its only live signal. `Received.relay` is None (blobs resolve via own relays).
client.on_direct_delivery(sink: Fn(Vec<Received>))  // register once, after open
client.after_direct(&[Received])              // the post-drain healing seam
                                              // (auto-sync / who-is / re-wrap) the
                                              // edge runs for a direct arrival
// presence (project 13, presence.md): peers volunteer `Here`; the router keeps
// contact keys lit for their TTL, in memory, and only reports a stranger's ping.
client.on_presence(sink: Fn(PresenceEvent))   // Online(key) / Offline(key) for
                                              // contacts, Stranger(key) otherwise
client.online() -> Vec<PublicKey>             // contact device keys lit right now
client.set_foreground(bool)                   // the edge: the user is at the app / left
client.presence_loop()                        // edge-spawned, forever: while foregrounded
                                              // and enabled, `Here` to every contact key
                                              // each 30 s on a held connection; "gone" on
                                              // leaving. Never queued, never deposited.
client.set_presence_enabled(bool) / presence_enabled()  // per device, default on
// render-before-deliver: `send`/`send_in` = stage + deliver, and an edge that
// shouldn't wait out delivery (the app) can run the halves itself. Staging is
// sync + local (seal, store, index, ledger) so the message is renderable the
// moment it returns — flagged `pending` by its own outbox entries; delivery
// then runs off the user's path. Dropping the handoff loses nothing: the
// ledger already owes the delivery and any flush trigger pays it.
client.stage_send(&[Contact], plaintext, blobs) -> StagedSend
client.stage_send_in(conversation, &[Contact], plaintext, blobs) -> StagedSend
client.deliver(&StagedSend) -> SendReceipt     // idempotent; re-runnable
// peer sync (D0a/D0b, sync-primitives.md): the client also *serves* — an
// accepting router on SYNC_ALPN answers get/get-successors from local
// storage for the client's lifetime. The relay transport is ALWAYS bound
// (empty map pre-profile — De5), so peers' relay URLs dial immediately on
// a fresh install; set_profile (async since De5) homes the RUNNING
// endpoint via insert_relay/remove_relay — profile changes apply live,
// no restart. Homing keeps this device reachable by key — and homing takes
// ~1s, which is why that transition is signalled rather than assumed:
client.await_reachable(within) -> Reachable     // De6c. ByKey = a home relay
                                              // connection is up, so peers
                                              // holding our key + relay url
                                              // can dial us NOW; NoHomeRelay
                                              // = no relay url, dial-by-key
                                              // can never work (still
                                              // directly dialable); NotYet =
                                              // not within the deadline.
                                              // Bounded because iroh's
                                              // `online()` never resolves at
                                              // all with no relay configured.
                                              // Advisory: sending and
                                              // draining dial the mailbox
                                              // directly and never wait on
                                              // this. `zink-cli listen`
                                              // prints it as `reachability:`.
// Serving gate (D0c): contacts-only — non-contacts get NotHeld / empty
// successors, indistinguishable from not-holding; own key always served.
// Auto-sync (D0d): every drain (recv / catch-up / nudge) heals orphaned
// conversations before the edge renders — missing ancestors trigger a
// by-key sync from the message's sender; the walk also pulls forward via
// get-successors. Best-effort; a drain never fails on an unreachable peer.
client.backfill(conversation, "<id>@<ip:port>") -> usize   // explicit peer addr
client.backfill_by_key(conversation, PublicKey) -> usize   // via the relay_url in
                                              // the peer's stored ContactRecord:
                                              // rendezvous at their relay, holepunch
                                              // to direct, relayed as fallback
client.home_relay_specs() -> Vec<String>      // full `dial[#relay-url]` specs — the
                                              // round-trip form for profile forms;
                                              // home_relays() stays mailbox-only
// identity discovery (D1a/D1b, who-is-this.md): the serve side answers
// WhoIs with the fresh self-record (own key) or a user-added contact's
// stored record — learned records are never re-served (hop 1, structural).
client.who_is(PublicKey) -> WhoIsOutcome      // dial every dialable contact AT ONCE
                                              // (De3; deadline min(connect_timeout, 5s)),
                                              // validate like a scanned QR, append to
                                              // the learned store with provenance;
                                              // answers + asked/unreachable counts.
                                              // MANUAL trigger only (privacy §5)
client.resolve_name(PublicKey) -> ResolvedName // petname > learned self-claims
                                              // (revision-ranked, provenance +
                                              // agreement surfaced) > Unknown
client.learned_candidates(PublicKey) -> Vec<(LearnedName, ContactRecord)>
                                              // resolve_name's groups, each with the
                                              // freshest record claiming the name —
                                              // the popup's promotable payload (D2c)
client.dismiss(PublicKey) / client.dismissed() // ignore an unknown key (persisted
                                              // presentation policy, groups.md §5)
client.who_is_among(PublicKey, &[PublicKey]) -> WhoIsOutcome
                                              // responder-scoped who_is (D2b) — the
                                              // auto-query's shape; also auto-run
                                              // per drain for unknown members of
                                              // legitimate conversations (gated by
                                              // has_contributing_contact, rate-
                                              // limited per (subject, conversation))
// avatars (D1d, who-is-this.md §8): encrypt-once; the key rides inside the
// signed Avatar claim (E2E channels only) — relays cache ciphertext.
client.set_avatar(Vec<u8>) -> AvatarReceipt   // cache + claim at next revision +
                                              // push to home relays
client.push_avatar() -> usize                 // re-push (startup / publish) — the
                                              // publisher outlives the cache TTL
client.avatar(PublicKey) -> Option<Vec<u8>>   // highest-revision claim across
                                              // stored + learned records; fetch
                                              // from the claim-carrier's relays,
                                              // verify (hash + AEAD), cache
```

`Received` carries the envelope (sender, conversation id, blob refs) and the opened
body as a `Result` — the *edge* decides presentation (print, webview, notification).
The actual signatures live in `crates/zink-client/src/client.rs` and its flow
modules — `client/{send,outbox,recv,contacts,who_is,profile,history,backfill}.rs`
(project 4 split the monolith; the root file keeps the struct, constructors and
wiring, each flow its own `impl` block with its types and tests). This sketch is
a map, not a contract.

## Decisions

- **No tokio dependency.** All flows are plain `async fn`s awaiting iroh futures; the
  binaries own the runtime. Keeps the crate portable (single-threaded WASM later).
- **Storage sits behind an async port** (project 9): `ClientState` is the typed
  layer — layout, encoding, cross-key invariants — over `ports/store.rs`'s byte
  store (`Get`/`Put`/`Delete`/`List` under typed path-like keys). `FsStore` is the
  native adapter, byte-identical to the earlier direct-`std::fs` layout (a golden
  test pins it); `IdbStore` is the browser adapter, over IndexedDB (one
  database, each key stored under its `/`-joined path). Async because the
  browser's backends are. An IndexedDB handle is not `Send`, so `IdbStore` is
  a channel to the one task that owns the database.
- **The whole crate builds and runs on wasm32** (project 11 S2) except the two
  native-only modules, `keystore` (a key file) and `adapters/fs_store`, and the
  `open*` constructors that use them. The browser has its own pair:
  `browser_keystore` (the seed in an IndexedDB database of its own) and a
  `Client::open_or_create(name)` with the native one's name and signature —
  key in database `name`, state in `<name>.state`. `Client::open_on` takes a
  key and store the edge already holds. Browser storage is evictable;
  `browser_keystore::request_persistence` asks the browser to keep it and
  reports the answer. What is *not* wasm-safe mostly still compiles
  there and fails only when run (`std::fs`, `std::time`'s `now()`,
  `tokio::spawn`), so two things stand guard, both in `web/smoke/run.sh`:
  clippy for the wasm target with `crates/zink-client/clippy.toml`'s deny-list,
  and the **browser tier** — `tests/browser.rs`, run in headless Chromium by
  `wasm-bindgen-test`: the store contract against `IdbStore`, and two clients
  on it through a real relay. Those checks live in the crate
  (`browser_checks`, behind the `browser-checks` feature) because they reach
  what an integration test cannot.
- **WASM deps are target-scoped** (`wasm-bindgen`, `js-sys`, `web-sys` only
  for `wasm32`, for the IndexedDB adapter).
- **iroh with `default-features = false, features = ["tls-ring"]`** (the WASM-proven
  configuration) — also sufficient native, so all consumers share one iroh config.
- Contacts remain `(key, relay entries)` — the ContactRecord wire format and QR
  exchange are C2. Since D0b an entry pairs the mailbox dial string with the same
  service's iroh relay URL (`RelayEntry`); the resolved `Contact` used by sends
  carries the mailbox strings, the relay URL feeds dial-by-key.
- **Learned records are not contacts (D1b, who-is-this.md §5/§7).**
  `<key-file>.state/learned/<subject>/<responder>.record` (+ receipt-time sibling)
  holds `who-is` answers with provenance — multiple records per key, latest per
  responder. Network input never mutates the contact store; freshness is read-time
  relay resolution (subject-served > user-added > contact-served, latest within a
  class), sealing keys come only from the user-added record until D3, and the
  profile name-attestation revision persists in `profile.revision` (bumped per
  rename — SPEC §3.2 supersession).
- **Errors are one crate-wide enum (`zink_client::Error`, De1).** Precise variants
  where an edge or test branches (`NoRelayUrl`, `NotAContact`, `ProfileIncomplete`,
  …), kind-grouped variants with a human payload elsewhere (`Storage`, `Transport`,
  …), `#[from]` pass-through for the protocol's typed errors. Edges that speak
  `Result<_, String>` convert at the boundary via `From<Error> for String`
  (Display) — presentation stays at the edge.
- **Blob cache (C3a): ciphertext at rest.** `<key-file>.state/blobs/<hash-hex>` holds
  encrypted blobs exactly as relays do; every read re-verifies against the referencing
  envelope (`open_blob`), so the cache is trusted no more than a relay. Own blobs are
  cached at send time — they get pushed to the *recipients'* relays, so the local copy
  is the only one we can render our own history from.

## Non-goals (C1)

ContactRecord/QR, UI, IndexedDB adapter, live delivery (C4), any protocol change.
