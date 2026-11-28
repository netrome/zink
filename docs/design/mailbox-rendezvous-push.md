# Design: Mailbox, Rendezvous & Push

Detailed design for the operational core of Phase 0 — how a message actually reaches
an offline recipient and wakes their device. Downstream of [SPEC.md](../SPEC.md) and
[DESIGN-PHILOSOPHY.md](../DESIGN-PHILOSOPHY.md).

Status: **partially superseded.** ⚠️ marks open decisions.

> **Superseded by the native-client pivot (2026-07-11, SPEC §11).** §6 (Web Push /
> VAPID) describes the *PWA* wake path and its "Android-first, no native wrapper"
> conclusion is now reversed: the MVP client is native (Tauri), so wake-on-message is
> a persistent live connection with an OS foreground service (SPEC §5.3
> "wake-on-message"), not Web Push. §6 stays as the design for the *future* PWA
> client. The mailbox, rendezvous, retention, and blob sections (§2–§5, §7–§9) are
> current and shipped; the wire messages are pinned in
> [mailbox-wire-protocol.md](./mailbox-wire-protocol.md).
>
> **§6 superseded again (project 12, 2026-11-28).** The relay does not send Web
> Push or hold VAPID keys. A device registers a **wake URL**; the relay POSTs it,
> empty, for a deposit left undrained, and a separate push gateway turns that
> into FCM or Web Push. §5's `register(push_sub?)` is `Register { wake }`. See
> mailbox-wire-protocol.md ("The wake") and SPEC §5.3.

---

## 1. Goals & non-goals

**Goals:** reliable delivery to offline devices; wake-on-message for a PWA; keep the
relay dumb and untrusted (ciphertext + minimal metadata); one delivery path for online
and offline; multi-relay and multi-device without special-casing.

**Non-goals:** the relay never sees plaintext, never orders messages (the DAG does),
never arbitrates identity, and stores nothing it isn't asked to. Read receipts and
delivery receipts are *app-level messages*, not relay features.

---

## 2. Relay: two co-located functions

One small binary, two distinct roles:

1. **iroh relay** — connectivity / NAT traversal for peers (standard iroh; used when
   two clients connect, and always for browser clients which can't hole-punch).
2. **Mailbox + push service** — an application protocol (custom iroh ALPN) spoken by a
   client *to the relay's own endpoint*: register, deposit, fetch, ack, plus a Web
   Push (VAPID) sender and an encrypted blob cache.

Clients reach the mailbox protocol over an authenticated iroh connection to the relay.

---

## 3. The unified delivery path

```
Sender (Bob)                 Alice's relay R              Alice's device A (closed → woken)
   │ resolve Alice → device keys + relays
   │  (from her ContactRecord, §rendezvous)
   │ deposit(envelope) ───────────▶│ store under mailbox[A] (+ any other
   │ ◀──────────── ack(msg-id) ────│  recipients on R that appear in envelope)
   │                               │
   │                               │ A live-connected? ── yes ─▶ forward now over live conn
   │                               │        │ no
   │                               │        ▼
   │                               │ Web Push (content-free) ─▶ push service ─▶ SW 'push' event
   │                               │                                              │ connect to R
   │                               │ ◀──────── fetch(since cursor) ───────────────│
   │                               │ ────────── [envelopes] ──────────────────────▶ decrypt locally,
   │                               │                                                upgrade notification
   │                               │ ◀──────── ack([msg-id…]) ────────────────────│
   │                               │ drop acked (else TTL backstop)               │
```

"Online" = a live connection draining the mailbox in real time. "Offline" = woken by
push, then drains. Same path; the only difference is forward-now vs. push-then-fetch.

*(Shipped shape, C4b: "forward now" is implemented as **nudge-and-fetch** — the relay
signals the live connection with a zero-length uni stream and the client runs its
normal fetch/ack drain, rather than the envelope being pushed down the live
connection. Same user-visible result, no second delivery path. See
[live-delivery.md](./live-delivery.md) §3 and the wire doc.)*

---

## 4. Rendezvous — finding where to deliver

- A recipient's **ContactRecord** (SPEC §3.6) lists her `relays`. Her devices each
  **register** a mailbox on each of those relays.
- To send, the sender resolves recipient device keys (identity resolution), collects
  the **distinct relays** across all recipients, and **deposits the envelope to each**.
  The envelope carries key-wraps for every recipient; each relay indexes it under the
  recipient device-keys it hosts. → deposit count = number of distinct relays, not
  devices.
- **Receiver side:** a device polls/subscribes to **all** its own relays and **dedups
  by message id** (content-addressed → free dedup). So a sender may deposit to one
  relay (cheap) or several (redundant) with no dup problem.
- **Online delivery** for two live peers still uses a direct iroh connection
  (relay-routed for browsers); the mailbox is the store for when the target isn't live.
- **Freshness — resolved (project 5, 2026-08-16;
  [relay-lifecycle.md](./relay-lifecycle.md)):** relay lists change, and the client
  heals: records re-fetch via `who-is-this` — automatically from the subject over any
  live channel (§6 there) — a re-scan updates the stored record in place, and the
  outbox re-resolves owed deliveries against current records instead of pinning dial
  strings (§2 there). The message-borne version hint stayed unshipped (a SPEC §11
  candidate if the residual gap ever bites). A device should keep an abandoned relay
  alive for a grace period. Brief mis-delivery windows are tolerated (best-effort,
  tenet 6).

---

## 5. Mailbox protocol

All ops run over an authenticated iroh connection to the relay. **Auth is implicit:**
the connection proves the peer's key, so the relay knows who it is talking to — no
separate signed challenge needed. (This refines SPEC §5.3's "signed challenge," which
is the stateless/HTTP fallback.)

| Op | Who | Auth | Effect |
|---|---|---|---|
| `register(push_sub?)` | a device, for its own mailbox | connection key = mailbox key | create/refresh mailbox; store push subscription |
| `deposit(envelope)` | any sender | connection key = sender key | store envelope, index under hosted recipients; forward-now or push |
| `fetch(since cursor)` | a device, own mailbox | connection key = mailbox key | return envelopes deposited after cursor |
| `ack(cursor \| [ids])` | a device, own mailbox | connection key = mailbox key | drop delivered envelopes; advance cursor |

- **Cursor:** a relay-local monotonic deposit index per mailbox. Purely a "what have I
  drained" marker; real ordering is the DAG, client-side.
- **Idempotency:** deposits dedup by message id, so sender retries are safe.
- **Deposit gating ⚠️:** this is *not* a privacy fork. The relay already reads
  `sender` and `recipients` from the **plaintext core** (it needs `recipients` to
  route), so relay-side gating leaks ~nothing extra — "authenticate the sender" and
  "know the graph" are the same coin, already spent. So the choice is just: **no
  gating** (simplest; fine at friends-scale — only contacts hold your key) vs.
  **relay-side gating** (rejects non-contacts before storage/push — worth it mainly to
  stop *push/storage* spam). *Lean: no gating for MVP;* add **capability-gating** (a
  token you issued, checked without a relay-held allowlist) when spam is real.

---

## 6. Push flow (Web Push / VAPID)

The fiddly part. Standard Web Push, used privacy-preservingly:

1. **Subscribe:** the PWA's service worker subscribes via the Push API → a
   `PushSubscription` (endpoint URL at the browser vendor's push service + `p256dh` +
   `auth`). The client `register`s this with **each** of its relays.
2. **Wake:** on a deposit with no live connection, the relay POSTs to the endpoint a
   payload encrypted per **RFC 8291** (so the push service can't read it) and signed
   with the relay's **VAPID** key (RFC 8292).
3. **Content-free:** the relay only has ciphertext, so the push says at most "you have
   N new messages" — never content. The SW wakes, connects, `fetch`es, decrypts
   **locally**, then upgrades the notification with the real sender/preview (the Signal
   pattern).
4. **Lifecycle:** subscriptions rotate; the SW handles `pushsubscriptionchange` and
   re-`register`s the new sub with all relays.

**Decryption fidelity — resolved: generic first.** This is a **client-only** concern:
the relay always sends a content-free push (it holds only ciphertext), so whether a
client later enriches the notification changes nothing in the protocol or the relay.
- *MVP:* push shows a generic "New message"; fetch/decrypt on app open. No private
  keys in the service worker.
- *Later (any client, no protocol change):* the SW decrypts to show sender + preview,
  reaching the device key via an IndexedDB keystore.

**Platform — resolved: Android-first.** Primary users are on Android, where PWA push is
reliable (FCM-backed, wakes in the background). iOS is **not optimised for**: Web Push
there needs a home-screen-installed PWA (iOS 16.4+) with some quirks — fine if it
works, but no native wrapper is planned for the MVP.

---

## 7. Blobs over the mailbox

- Body is content-addressed and encrypted once; only the sealed content-key is
  per-recipient (SPEC §7). The **blob itself** must sit where each recipient can fetch
  it while the sender is offline.
- The uploader pushes each blob to the **blob cache of each distinct recipient-relay**
  (once per relay, not per device). Recipients fetch by hash; the relay serves from
  cache (TTL / size cap / LRU). Fetch of an already-held blob is deduped by hash.
- Thumbnails travel the same way; the small thumb makes previews instant before the
  full-res pull.

---

## 8. Retention, acks, receipts

- Per-device mailbox drops an envelope once **that device acks**, or on **TTL backstop**
  (e.g. 30 days) if it never returns. Each device's copy is independent.
- Blob cache: TTL + size cap, LRU eviction.
- **Delivery/read receipts are app-level messages** (a tiny fan-out message back), not
  relay features — keeps receipts E2E and the relay dumb.
- On foreground/startup a client always `fetch`es to cover dropped pushes (belt & suspenders).

---

## 9. What the relay learns (metadata)

- Which device keys have mailboxes (`register`).
- Per deposit: `sender` and `recipients` (both plaintext in the message core), sizes,
  timing — independent of how the deposit is authenticated.
- Via the push service: that a device was woken, and when.
- The device's wake URL, if it registered one: which push gateway it uses and
  its push token, a stable handle for that install. The gateway and the push
  service behind it learn that the token was woken, when, and from which relay
  address; neither sees a zink key or any content.

Never: message content, identity clustering, or ordering. Running your own relay is the
mitigation; the protocol assumes the relay is untrusted regardless.

---

## 10. Decisions

**Resolved:**
- **Deposit gating** — none for MVP (rate/size caps + client filtering); capability-
  gating when spam is real. Not a privacy fork — the relay reads the plaintext core
  regardless.
- **Push fidelity** — generic "New message" for MVP; SW-decrypt is a client-only
  enhancement with no protocol tie.
- **Platform** — Android-first; iOS best-effort (installed PWA), no native wrapper for MVP.
- **Relay redundancy** — sender's choice; the receiver dedups by message id either way.
- **Mailbox transport** — iroh ALPN (connection identity gives auth for free).

**Still open (implementation-level):** push payload format & VAPID setup. *(The
deposit/fetch/ack wire messages and cursor semantics are resolved in
[mailbox-wire-protocol.md](./mailbox-wire-protocol.md). Blob-cache eviction is
TTL-based: pushed blobs are protected for a TTL, then GC collects them — B4.)*

---

## 11. Spec refinements this implies

- SPEC §5.3: mailbox auth is **implicit in the iroh connection identity**; the
  "signed challenge" is only the stateless fallback.
- SPEC §4.1: note the envelope is the deposit unit and relays index it per recipient.
- SPEC §3.6: ContactRecord `relays` is the rendezvous anchor; add the freshness/lazy-
  propagation note.
