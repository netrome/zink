# Contact identity: names are not handles

> **Status: ✅ done — closed 2026-12-26** (scoped the same day). Trigger:
> a new "Mårten" could not be added while a stale one existed, and the stale
> one could be neither deleted nor renamed out of the way.

## Goal

Any number of contacts may share a name, and a contact can be deleted. The
design is [multi-device.md §7](../../design/multi-device.md).

## Decisions

| Decision | Resolution |
|---|---|
| Handles | **Ids and keys for every act.** A person act takes a `PersonId`, a device-entry act the entry's own (first) key. Names resolve only where a human types one, and one that several fit is refused (`Error::AmbiguousName`). |
| Entry petnames | **Kept** under the person label. Dropping them needs a migration and loses per-device naming. |
| Namesakes on screen | Each shown with its device label and short key while the name is shared. |
| Adding a taken name | The app asks: someone new, or another device of theirs. |
| Delete | **Local, per person; conversations stay.** Not a block, not synced, and a published repudiation survives it. |

No wire or storage format changed.

## Slices

- [x] **S1 · Acts take ids and keys.** Vouch, split, relay override, relay
  status and rename take the entry key; send, add-to-chat and the draft's
  "you already have" list take person ids; "ask friend" takes the friend's
  key. On-screen names come from one place (`Client::names`), which also
  fixes two bugs: chat senders and notifications kept showing the petname
  from before a rename, and "you already have" found nothing after one.
- [x] **S2 · Names may repeat.** The uniqueness check and
  `Error::PetnameCollision` are gone. The hint, and the question on every
  path that adds someone: scan, paste, invite link, a stranger's page, a
  sibling's offer.
- [x] **S3 · Delete.** `Client::delete_person`, "delete contact" on the
  person page, `person-delete` in the CLI.

Covered by tests in the client and the command layer, a CLI run with two
Bobs, and `web/e2e`: a second bob is asked about, listed apart from the
first, and deleted. Not run: Android, and the desktop window (its shell
compiles).

## Follow-ups (not this project)

- **An add under the same name still updates silently in the core.** For a
  record sharing a key with a stored contact, `add_contact` takes a matching
  petname as the confirmation (multi-device.md §4). The app shows its update
  card first, so only the CLI relies on it; a name should not confirm
  anything, and `update_contact` exists.
- Look-alike letters in names are not detected.
