# Emoji reactions: a message that says "👍 to that one"

> **Status: 🚧 in progress (scoped 2026-12-31).** Trigger: zink is used as a
> daily chat app and reactions are the first thing missing.

## Goal

React to any message with one or more emoji, see who reacted with what, and
take a reaction back. A client that does not know reactions shows each one as
a readable line of text instead of losing it.

A reaction is an ordinary message whose body follows a text convention. No
change to `zink-protocol`, the relay, push, or any hashed struct. The
convention lives in `zink-client`, shared by the app, the web client and the
CLI.

## The convention

```
👍 to "So here's the plan, 1. you enter the rea…" zink:msg:<id>     add
👍 fro "So here's the plan, 1. you enter the rea…" zink:msg:<id>    remove
```

- `<id>` is the target's message id, base64url without padding (43 characters).
- The quote is for human readers only: the first 40 characters of the target's
  text, newlines flattened to spaces, `…` when cut. It is left out when the
  target has no text (an image).
- A body is a reaction only if the whole body matches: the emoji first, then
  `to` or `fro`, the id last. The quote is never read. Anything else is plain
  text.

## Decisions

| Decision | Resolution |
|---|---|
| Carrier | A text body, not a `zop\0` op frame. Op frames render as nothing and carry own-device state; a reaction is chat content, so it degrades to visible text for a client that does not speak it. |
| Id encoding | base64url, unpadded: 43 characters against 64 for hex. `data-encoding` is already in the tree; base58 would add a dependency. |
| Add / remove words | `to` and `fro`. Fixed, never localised: the body is a wire convention, the UI wording is separate. |
| Emoji | A short run of symbols: at most 64 bytes, no whitespace, control or alphabetic characters. So `👍`, `🇸🇪`, `1️⃣` and `+1` react; `lol` does not, and makes the body plain text. Not "one grapheme cluster": telling that needs a segmentation dependency. |
| Quote | 40 characters. Cosmetic. A supporting client trusts only the id, so a quote that does not match the target changes nothing it renders. |
| Several per person | Yes, as in Slack. State is a set of (person, target, emoji). |
| Which op wins | For each (person, target, emoji): the op with the highest Lamport `logical`, ties broken by message id. `to` = present, `fro` = absent. Not per-sender `seq`: an add from the laptop and its removal from the phone are two sender keys, and only `logical` orders them (a removal that saw the add always has the higher value). Two ops that crossed in flight resolve the same way on every device that holds both. |
| Person | The viewer's own clustering of keys, as everywhere else. Two viewers who cluster differently may count differently. |
| Unattached | A reaction whose target is not held, or is in another conversation, attaches to nothing and is hidden by default. |
| Detail view | The ☺ button on a message opens one sheet: react, and below that who reacted with what. A chip is a toggle, so it cannot also open the list; on a desktop its tooltip names who. Part of the base feature. |
| Reacting to a reaction | In the detail view only, behind an advanced setting. An entry stands for the winning `to` message, which has an id like any other; its own reactions show as tiny chips on the entry, and opening the entry shows the same detail view one level down. One level drawn at a time, eight levels down at most: a peer can chain reactions without end, and the UI reads them nested. The fold is unchanged: it already attaches by id. |
| A reaction that is taken back | Reactions on it attach to a message that is no longer shown, so they disappear with it. Adding the same emoji again is a new message and starts empty. |
| Quote of a reaction | When the target is itself a reaction the quote is its emoji only: `😂 to "👍" zink:msg:<id>`. No nested quotes. |
| Settings | Two switches, both off by default. *Show unattached reactions*: reactions with a missing target appear in the chat as lines of text — for debugging. *React to reactions*: enables it in the detail view. The chat itself never shows reactions as lines. |
| Hostile input | Parsing returns `Option`, never panics. Anyone may type the convention by hand: that is reacting, attributed to the verified sender like any message. |
| Unread, snippet and order | A reaction does not count as unread (the number on the chat-list row), does not replace the row's preview line, and does not move the chat up the list. |
| Notifications | Only for a `to` on an ordinary message one of my own keys sent: `Alice reacted 👍 to "…"`. A `fro` never notifies, and neither does a reaction to a reaction, whatever the settings. |
| Old builds | Show each reaction as a line of text until updated. This is the intended fallback. |

## Slices

- [x] **S1 · Client core and CLI.** 2026-12-31. `client/reactions.rs`: the
  `Emoji` and `ReactionOp` types, parse and format, and the fold as a pure
  function. `history()` still lists every message; each carries `reactions`
  (what stands on it, oldest first) and `reaction` (set when it is one, with
  whether its target is held). `stage_reaction` is the one send, taking `To`
  or `Fro`. A body over 512 bytes, or one with blobs attached, is not a
  reaction. CLI: `react`, `unreact`, `history --ids`; history prints chips
  under the target (`[👍 Bob, me] [🎉 Bob]`) and no line for an attached
  reaction. `data-encoding` is now a direct dependency of `zink-client`.
- [x] **S2 · Side effects.** 2026-12-31. In `zink-client`: a summary's
  `last` and `last_timestamp_ms` are the newest message that is not a
  reaction, so a reaction neither previews nor moves a chat up the list; the
  read marker gains a `read-reactions` count beside `read-count`, and `unread`
  sets reactions aside. Every message is opened only for a conversation with
  arrivals since the last read. In `app/commands`: `messages` gives a reaction
  no row, and `notify_arrivals` announces only a `to` on an ordinary message
  of mine (`reacted 👍 to "see you at 8"`), via the new
  `Client::reaction_target`. The CLI's `N message(s)` still counts reactions.
- [x] **S3 · UI.** 2026-12-31: built; **owed: a look on a phone and in a
  desktop window** — checked here only as a headless render of the styles.
  A `react` command (staged like a send) and `reactions` on the `Message`
  DTO. `app/ui/src/reactions.rs`: chips under the bubble, mine tinted, a tap
  adds or takes back; a ☺ button in the sender line (shown on hover where
  there is a pointer) opens a sheet from the bottom with six quick emoji, a
  box for any other, and who reacted with what. Picking closes the sheet.
- [x] **S4 · Advanced settings.** 2027-01-01: built; **owed: the same look
  as S3.** Two ticks under *reactions* on the settings page, kept in
  `localStorage` like the web app's address. *Show unattached reactions*:
  `messages` takes `unattached` and then gives such a reaction a row of
  text. *React to reactions*: the `Reaction` DTO carries what stands on it;
  the sheet lists one entry per reaction with tiny chips, a tap opens it one
  level down with a way back, and reacting there keeps the sheet open.
- [x] **Docs.** 2027-01-01. [`docs/design/reactions.md`](../../design/reactions.md):
  the form, the fold, what a reaction should not do, and why.

## Non-goals

- Custom or image emoji.
- Per-emoji or per-chat notification settings.
- Any protocol-level reaction type, or a way to reference messages other than
  by id in the body.
