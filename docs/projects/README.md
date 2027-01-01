# Projects

Numbered, **time-bound** efforts — each has a goal and an end. A project's folder
holds its tracker (the slice checklist + the narrative record of what was done and
learned). Durable knowledge a project produces does **not** stay here: it
graduates to [`docs/design/`](../design/) (subsystem rationale),
[`docs/decisions/`](../decisions/) (ADRs), or SPEC §11 (protocol decisions). When a
project closes, its tracker is marked complete and kept as the record.

Start a new effort as the next number: `docs/projects/N-name/`.

| # | Project | Status | Tracker |
|---|---|---|---|
| 1 | MVP — protocol + relay + native client to a usable product | ✅ complete (2026-07-26) | [1-mvp/build-plan.md](./1-mvp/build-plan.md) |
| 2 | UI facelift — first coherent UX/visual pass over the app | ✅ complete (2026-07-26) | [2-ui-facelift/tracker.md](./2-ui-facelift/tracker.md) |
| 3 | Ports & adapters — time + transport behind traits (client-side) | ✅ complete (2026-08-14) | [3-ports-and-adapters/tracker.md](./3-ports-and-adapters/tracker.md) |
| 4 | Module split — carve `client.rs` (and `app/ui`), keep `Client` | ✅ complete (2026-08-15) | [4-module-split/tracker.md](./4-module-split/tracker.md) |
| 5 | Relay lifecycle — scan, heal, and honest delivery state | ✅ complete (2026-08-16) | [5-relay-lifecycle/tracker.md](./5-relay-lifecycle/tracker.md) |
| 6 | UI polish — people-picking, membership, everyday ergonomics | ✅ complete (2026-08-20) | [6-ui-polish/tracker.md](./6-ui-polish/tracker.md) |
| 7 | Profile pages — one person page over a key cluster | ✅ complete (2026-08-23) | [7-profile-pages/tracker.md](./7-profile-pages/tracker.md) |
| 8 | Shared conversation names — my lens travels, theirs renders | 💡 proposed (2026-08-20) | [8-shared-conversation-names/tracker.md](./8-shared-conversation-names/tracker.md) |
| 9 | Storage port — state I/O joins time and transport | ✅ complete (2026-11-05) | [9-storage-port/tracker.md](./9-storage-port/tracker.md) |
| 10 | Direct blob delivery — referent before reference, then blobs peer-to-peer | 🚧 in progress (scoped 2026-10-17) | [10-direct-blob-delivery/tracker.md](./10-direct-blob-delivery/tracker.md) |
| 11 | PWA — the browser client, as a second shell over the same core | ✅ complete (2026-12-13) | [11-pwa/tracker.md](./11-pwa/tracker.md) |
| 12 | Invite fast path — from link to chat in one screen | ✅ complete (2026-12-14) | [12-invite-fast-path/tracker.md](./12-invite-fast-path/tracker.md) |
| 13 | Presence — the online marker, volunteered peer to peer | ✅ complete (2026-12-15) | [13-presence/tracker.md](./13-presence/tracker.md) |
| 14 | Push notifications — a wake URL, a stateless gateway, FCM | ✅ complete (2026-12-26) | [14-push-notifications/tracker.md](./14-push-notifications/tracker.md) |
| 15 | Contact identity — names may repeat, contacts can be deleted | ✅ complete (2026-12-26) | [15-contact-identity/tracker.md](./15-contact-identity/tracker.md) |
| 16 | Profile facelift — one profile page, details one tap down | 🚧 in progress (scoped 2026-12-29) | [16-profile-facelift/tracker.md](./16-profile-facelift/tracker.md) |
| 17 | Emoji reactions — a message that says "👍 to that one" | ✅ complete (2027-01-01) | [17-emoji-reactions/tracker.md](./17-emoji-reactions/tracker.md) |
| 18 | Photo crop — pick the face out of any picture | 🚧 in progress (scoped 2027-01-01) | [18-photo-crop/tracker.md](./18-photo-crop/tracker.md) |

*Projects 1–2 closed the same day; project 2 ran parallel to the tail of
project 1. Projects 3–4 are the post-MVP engineering-excellence iterations:
3 moved time and transport behind ports; 4 is the module split sequenced
after it, so the split lands on 3's clean seams. Projects 5–6 run
concurrently on separate branches: 5 is client/delivery work, 6 is app-layer
UX; their shared surfaces (`chat.rs`, the Person view) are disjoint in
content, so rebases are expected to be textual noise only.*
