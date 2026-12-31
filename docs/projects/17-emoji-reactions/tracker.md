# Emoji reactions: a message that says "👍 to that one"

> **Status: 💡 proposed (2026-12-31), to scope.** Trigger: zink is used as a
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
👍 to "So here's the plan, 1. you enter the rear…" zink:msg:<id>     add
👍 fro "So here's the plan, 1. you enter the rear…" zink:msg:<id>    remove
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
| Emoji | One grapheme cluster, capped in bytes. A longer first token makes the body plain text. |
| Quote | Cosmetic. A supporting client trusts only the id, so a quote that does not match the target changes nothing it renders. |
| Several per person | Yes, as in Slack. State is a set of (person, target, emoji). |
| Which op wins | For each (person, target, emoji): the op with the highest Lamport `logical`, ties broken by message id. `to` = present, `fro` = absent. Not per-sender `seq`: an add from the laptop and its removal from the phone are two sender keys, and only `logical` orders them (a removal that saw the add always has the higher value). Two ops that crossed in flight resolve the same way on every device that holds both. |
| Person | The viewer's own clustering of keys, as everywhere else. Two viewers who cluster differently may count differently. |
| Unattached | A reaction whose target is not held, or is in another conversation, attaches to nothing and is hidden by default. |
| Detail view | Hover or tap a message's chips to open a list of its reactions: one entry per (person, emoji). Part of the base feature. |
| Reacting to a reaction | In the detail view only, behind an advanced setting. An entry stands for the winning `to` message, which has an id like any other; its own reactions show as tiny chips on the entry, and opening the entry shows the same detail view one level down. Any depth, one level drawn at a time. The fold is unchanged: it already attaches by id. |
| A reaction that is taken back | Reactions on it attach to a message that is no longer shown, so they disappear with it. Adding the same emoji again is a new message and starts empty. |
| Quote of a reaction | When the target is itself a reaction the quote is its emoji only: `😂 to "👍" zink:msg:<id>`. No nested quotes. |
| Settings | Two switches, both off by default. *Show unattached reactions*: reactions with a missing target appear in the chat as lines of text — for debugging. *React to reactions*: enables it in the detail view. The chat itself never shows reactions as lines. |
| Hostile input | Parsing returns `Option`, never panics. Anyone may type the convention by hand: that is reacting, attributed to the verified sender like any message. |
| Unread and snippet | A reaction does not count as unread (the number on the chat-list row) and does not replace the row's preview line. |
| Notifications | Only for a `to` on a message one of my own keys sent: `Alice reacted 👍 to "…"`. A `fro` never notifies. |
| Old builds | Show each reaction as a line of text until updated. This is the intended fallback. |

## Slices

- [ ] **S1 · Client core and CLI.** Parse and format next to `lens.rs`; fold
  reactions onto their targets in `history()`; `react` / `unreact` sends; CLI
  commands. Tests: round trip, strict matching, hostile bodies, several emoji
  per person, removal from a sibling device, crossed add and remove,
  unattached target, target in another conversation.
- [ ] **S2 · Side effects.** Unread count, row snippet and notification rules
  in `app/commands`.
- [ ] **S3 · UI.** Chips under a bubble with counts; a picker; tap a chip to
  add or remove your own; the detail view.
- [ ] **S4 · Advanced settings.** *Show unattached reactions*; *react to
  reactions* — tiny chips on a detail-view entry, react to an entry, open it
  one level down.
- [ ] **Docs.** `docs/design/reactions.md`: the convention and the fold rule,
  for other client authors.

## Non-goals

- Custom or image emoji.
- Per-emoji or per-chat notification settings.
- Any protocol-level reaction type, or a way to reference messages other than
  by id in the body.

## Open

- **Quote length.** 40 characters is a guess.
- **Notifying a reaction to my reaction.** The rule as written notifies it
  ("a `to` on a message one of my keys sent"), even with *react to reactions*
  off on my side. Keep, or notify only for reactions to non-reaction messages?
