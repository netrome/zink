# Design: Presence (the online marker)

A contact's client shows a dot while I am actively using zink. Downstream of
[direct-delivery.md](./direct-delivery.md) (the peer path it rides) and
[sync-primitives.md](./sync-primitives.md) (the peer ALPN).

Status: **built through the app (project 13 S1–S3, 2026-12-15); run only
in browsers so far.** ⚠️ marks open decisions.

## 1. Goal & non-goals

**Goal.** While my app is in the foreground, my contacts' clients can show
that I am online, and stop showing it shortly after I leave.

**Non-goals.** Last-seen times, typing indicators, read receipts; any relay
involvement or relay change; persisting presence; enforcing reciprocity.

## 2. Why reachability is not enough

SPEC §5.1 says "reachability *is* the presence signal". That holds for
routing, not for people: an Android device is dialable around the clock (the
foreground service), so "reachable" does not mean "here". Presence is a
separate fact that only the device's owner can state — so the owner
volunteers it, to keys they chose (tenet 3). Nobody is asked, least of all a
relay (the query declined in [fast-failure.md](./fast-failure.md) §B stays
declined).

## 3. Wire

One op appended to `SyncOp`, one result appended to `SyncResult`:

```rust
SyncOp::Here { ttl_secs: u32 }   // "I am here; believe it for this long"
SyncResult::Noted                // the only answer, whatever the receiver did
```

- The claimant is the connection's device key, which the transport already
  proves. Nothing is signed, hashed, stored or forwarded.
- No timestamp. The receiver counts `ttl_secs` on its own monotonic clock, so
  clock skew cannot matter and a ping cannot be replayed later.
- `ttl_secs: 0` means "gone" — sent best-effort on leaving the foreground.
- Sent over a peer connection only, **never deposited**. A failed dial is
  dropped: no outbox, no retry, no mailbox fallback. A parked ping would be
  stale on delivery and would hand the relay a heartbeat.
- `SyncRequest` rides the existing version tag; `Here` is an appended variant
  like `WhoIs` and `Deliver` were. A client that predates it fails the decode
  and answers `Error { Malformed }` like any other reply, so the ping is a
  no-op. The sender reads that answer as "no presence support", not as a
  failure.

## 4. Receiver

- Always answer `Noted`, whoever asked and whatever we did with it.
- From a **stored contact's key**: keep `online_until` per device key, **in
  memory**, set to `now + min(ttl_secs, MAX_TTL)`. The clamp stops a peer
  pinning itself green. A fresh process knows nobody is online.
- From **any other key**: nothing enters the table and no dot can result.
  The edge is told "this key said here" and decides what that is worth —
  the gate on strangers is client policy, not a library rule. The app
  ignores it; a bot with no contacts (the secret santa agent) uses it to
  notice someone who just added it. It is a hint, not an "added me"
  protocol: it only arrives if the newcomer has presence on and can reach
  us. A stranger's "gone" (`ttl_secs: 0`) is not reported.
- Stranger reports are coalesced to one per key per `PING_INTERVAL`, through
  a fixed-capacity in-memory set of recently reported keys. When the set is
  full, further new keys are not reported until entries age out, so fresh
  keys cannot grow memory or flood the edge. The price: someone with many
  keys can hide a real newcomer for up to one interval, after which the
  newcomer's next ping reports. Acceptable for a hint.
- A person is online if any of their keys is — client-side clustering, as
  everywhere else.
- **Positive-only.** A dot means "said so within the TTL". No dot means "no
  evidence", never "offline": the ping may simply not have got through.
- The edge registers one sink, `Client::on_presence`, in the style of
  `on_direct_delivery`, and gets one event type: `Online(key)` and
  `Offline(key)` when a contact key's state flips (expiry included), and
  `Stranger(key)` for the report above. `Client::online()` answers "who is
  lit now" for a render.

## 5. Sender

- The edge tells the client when it gains and loses the foreground
  (`Client::set_foreground(bool)`). The client owns the loop
  (`Client::presence_loop`); the edge spawns it, as with the subscription
  loop.
- In the app, "foreground" is **the page is visible** (Page Visibility),
  reported by the UI — the one layer all three shells share, so there is no
  per-platform code: a backgrounded Android activity, a minimized desktop
  window and a hidden browser tab all hide the page. On desktop that makes
  a visible window "here" even when another has the focus: focus would
  flap the dot on every alt-tab, and each flap drops the held connections.
  ⚠️ Seen working in browsers only; the Android webview and webkit2gtk
  still have to be watched doing it on a device (project 13 S4).
- While foregrounded, every `PING_INTERVAL` send `Here` to each dialable
  device key of each stored contact. Starting values ⚠️: interval 30 s,
  TTL 75 s, `MAX_TTL` 120 s.
- The connection to each contact is held while foregrounded and reused
  across ticks; a tick redials only when it has dropped. That, more than
  the interval, sets the battery and relay-traffic cost (§6).
- Adding a contact while foregrounded pings that contact at once, not on
  the next tick.
- Every stored contact is pinged, mutual or not, so a ping tells its
  receiver "this key holds my record and is here now" — including a
  receiver who never added us back.
- Dials spend the reach ledger exactly as sends do, so an offline contact
  costs one bounded dial per cooldown, not one per tick. A contact coming
  online pings us, which is itself the evidence that re-licenses the dial.
  ⚠️ Not instantly: the ledger honours a running cooldown over newer
  evidence, so after a contact comes back our dot can reach them up to a
  minute late. Measure before changing the ledger's precedence.
- A peer that answers a ping with anything but `Noted` is not asked again
  during that stay in the foreground, and is not counted unreachable.
- A held connection that stops answering is dropped and redialed at the
  next tick; the TTL (two and a half intervals) covers the one missed ping.
- **On by default**, one setting to turn it off
  (`Client::set_presence_enabled`, kept per device). Off means we send
  nothing — turning it off while foregrounded says "gone" — and we still
  show others. Recipients, interval and the dot itself are client
  policy and stay out of `zink-protocol`.

## 6. Costs, accepted

- **Relay metadata.** Opening the app dials every contact, so the relays
  coordinating those dials see the contact set in timing form — today they
  see it only on a send. Native pairs that holepunch leak only that setup.
- **Browsers.** Their peer connections are relay-carried (ADR 0005), so the
  relay also sees the ping cadence per contact. Ciphertext only, but a
  recognisable pattern.
- **The setting hides the dot, not reachability.** Contacts can still learn
  that a device is dialable by dialing it, as they can today.
- **Battery and traffic** are N small requests per tick while foregrounded.
  ⚠️ Measure on the phone before fixing the interval.

## 7. Doc changes when built

- SPEC §5.1: reachability stays the *routing* signal; presence is a
  volunteered peer op. New §11 row: "Presence — volunteered `Here` op,
  peer-only, never relayed as a message".
- direct-delivery.md §1: the "no presence UI" non-goal points here.

## 8. Tests

Fabricated clocks throughout: a ping lights the key; expiry and `ttl 0`
clear it; an oversized TTL is clamped; a non-contact's ping lights nothing, is
answered `Noted` and reaches the edge once per interval; a full stranger set
reports no new keys; adding a contact pings it immediately; backgrounding
stops the loop; a failed dial leaves
nothing in the outbox.
