# Presence: the online marker

> **Status: 🚧 in progress (scoped 2026-12-15).** Trigger: there is no way to tell
> whether a contact is around right now.

## Goal

While my app is in the foreground, my contacts see a dot by my name; it goes
shortly after I leave. Works on Android, desktop and in the browser, with no
relay change. The design is [presence.md](../../design/presence.md).

## Decisions

| Decision | Resolution |
|---|---|
| Who states presence | **The device's owner volunteers it** to the contacts it chose. Nobody is asked, no relay is involved. |
| Wire | `SyncOp::Here { ttl_secs }` → `SyncResult::Noted`, appended variants. Peer connection only, never deposited. |
| What a dot claims | "Said so within the TTL." No dot is no evidence, not "offline". |
| Pings from non-contacts | **Client policy.** The library never lights a dot for them, but tells the edge; the app ignores it, a bot may act on it. |
| Default | On, one setting to turn it off. Off stops sending; others still show. |

## Slices

- [x] **S1 · The op and the receiver.** 2026-12-15. `Here` / `Noted` in
  `zink-protocol`; the handler in `zink-client` with the in-memory table
  (`presence.rs`): contacts only, TTL clamped to 120 s, `ttl 0` clears,
  expiry clears. A non-contact's ping lights nothing and reaches the edge
  as a report, one per key per 30 s, from a set capped at 256 keys. The
  edge surface is `Client::on_presence` (`Online` / `Offline` / `Stranger`)
  and `Client::online()`. A client without the op answers it
  `Error { Malformed }`, pinned by a test. SPEC §5.1 and the §11 row are
  written. No shell uses any of it yet.
- [x] **S2 · The sender.** 2026-12-15. `Client::set_foreground(bool)` and
  `Client::presence_loop()`, which the edge spawns: while foregrounded and
  enabled, `Here` (TTL 75 s) to every stored contact's dialable keys each
  30 s, on one held connection per key; "gone" on leaving or on turning
  the setting off. Dials spend the reach ledger; a failed dial queues
  nothing; a peer that does not know the op is asked once per stay; a
  contact added while foregrounded is pinged at once. The setting is
  `Client::set_presence_enabled`, per device, default on. Two wired clients
  in a test: one comes to the foreground and the other sees it, it leaves
  and the other stops seeing it.

  Left for S4 to measure: after a contact comes back, our dot can reach
  them up to a minute late (the reach cooldown outranks newer evidence).
- [ ] **S3 · The shells and the dot.** Foreground signal from each shell
  (Android resume/pause, desktop window focus, browser Page Visibility); the
  dot on a person wherever they are listed and in a chat header; the setting
  on Me, saying plainly what off does and does not hide.
- [ ] **S4 · Run it and close.** Two real devices plus a browser tab, dots
  appearing and going. Measure battery and traffic on the phone with the
  app open, then fix interval, TTL and clamp. Graduate: presence.md status
  and its ⚠️s.

## Non-goals

- Last-seen times, typing indicators, read receipts.
- Any relay change, or a ping that is deposited or forwarded.
- Choosing recipients per contact, or enforcing reciprocity.
- A connection-quality view.
