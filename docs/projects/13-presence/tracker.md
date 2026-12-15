# Presence: the online marker

> **Status: 💡 scoped 2026-12-15.** Trigger: there is no way to tell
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

- [ ] **S1 · The op and the receiver.** `Here` / `Noted` in
  `zink-protocol`; the handler in `zink-client` with the in-memory
  `online_until` table: contacts only, TTL clamped, `ttl 0` clears, expiry
  clears, an event on each flip. A non-contact's ping stores nothing and
  reaches the edge as a coalesced, bounded report. Confirm a client without the op answers it
  cleanly. Tests on fabricated clocks, per presence.md §8.
- [ ] **S2 · The sender.** `Client::set_foreground(bool)` and the ping loop:
  every stored contact's dialable keys, dials through the reach ledger, a
  failed dial leaves nothing behind, "gone" on leaving, an immediate ping to
  a contact added while foregrounded. The on/off setting
  in client state. Two clients in a test: one comes to the foreground, the
  other sees it; it leaves, the other stops seeing it.
- [ ] **S3 · The shells and the dot.** Foreground signal from each shell
  (Android resume/pause, desktop window focus, browser Page Visibility); the
  dot on a person wherever they are listed and in a chat header; the setting
  on Me, saying plainly what off does and does not hide.
- [ ] **S4 · Run it and close.** Two real devices plus a browser tab, dots
  appearing and going. Measure battery and traffic on the phone with the
  app open, then fix interval, TTL and clamp. Graduate: SPEC §5.1 and the
  §11 row, the direct-delivery.md non-goal, presence.md status and its ⚠️s.

## Non-goals

- Last-seen times, typing indicators, read receipts.
- Any relay change, or a ping that is deposited or forwarded.
- Choosing recipients per contact, or enforcing reciprocity.
- A connection-quality view.
