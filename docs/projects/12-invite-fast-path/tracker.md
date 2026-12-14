# Invite fast path: from link to chat in one screen

> **Status: ✅ done — closed 2026-12-14** (scoped the same day). Built and
> run end to end. Trigger: a first-time user opening an invite link faced
> three setup screens and about six actions before she could write to the
> person who invited her.

## Goal

A new user who opens an invite link types a name, taps **join**, and is in a
chat with the inviter. UI only: no change to the link, a command's wire shape,
or the protocol. Existing links get the new flow.

## Decisions

| Decision | Resolution |
|---|---|
| Where the shortcut lives | **In the client's flow, not in the link.** Any page can make a link, so a link must not be able to switch a prompt off. Every invite link gets the same flow. |
| Relay adoption | Still a confirmed choice (project 11, S9), now confirmed by **join** with the relays named under it, instead of a separate question. **set up another way** opens the full steps. |
| What is asked | The name only. Device label and photo stay on Me. |
| Where it ends | In the chat with the inviter. The "your code" screen is skipped; the code is on Me. |
| When relays say no | One mailbox is enough to join; a relay that refused is named in the status line. With none, the full relay step takes over, refusal and own key shown, as today. |

The durable form of these is in
[ui-design-system.md §3](../../design/ui-design-system.md).

## Slices

- [x] **S1 · One-screen join.** 2026-12-14. A new user with an invite that
  names a relay sees: who invited them, a name field, **join**, and "your
  messages will be held at `<relays>`". Join asks the relays for a mailbox,
  saves the profile and adds the inviter. Setup without an invite, or from
  an invite that names no relay, is unchanged. UI only (`onboarding.rs`).
- [x] **S2 · Land in the chat.** 2026-12-14. Join ends in a draft chat with
  the inviter. A draft chat now starts with the cursor in the message box,
  however it was opened: there is nothing on it to do but write.
- [x] **S3 · Run it.** 2026-12-14. `web/e2e`: carol opens alice's link,
  sees both of alice's relays named, joins, is told the closed one refused
  her, and her first message reaches alice.

  Not covered by a run: every relay refusing (the fall back to the relay
  step), **set up another way**, and the deployed secret-santa link, which
  is tried by hand after the close.

## Non-goals

- Anything new in the link (name, device label, flags, per-invite tokens).
- The inviter supplying the newcomer's details over a message.
- Changing the flow for a user who is already set up (the confirm card stays).
