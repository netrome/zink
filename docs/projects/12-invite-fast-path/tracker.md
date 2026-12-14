# Invite fast path: from link to chat in one screen

> **Status: 💡 proposed (scoped 2026-12-14).** Trigger: a first-time user
> opening an invite link faces three setup screens and about six actions
> before she can write to the person who invited her.

## Goal

A new user who opens an invite link types a name, taps **join**, and is in a
chat with the inviter. UI only: no change to the link, a command's wire shape,
or the protocol. Existing links get the new flow.

## Decisions

| Decision | Resolution |
|---|---|
| Where the shortcut lives | **In the client's flow, not in the link.** Any page can make a link, so a link must not be able to switch a prompt off. Every invite link gets the same flow. |
| Relay adoption | Still a confirmed choice (project 11, S9), now confirmed by **join** with the relay named under it, instead of a separate question. **change** opens the full relay step. |
| What is asked | The name only. Device label and photo stay on Me. |
| Where it ends | In the chat with the inviter. The "your code" screen is skipped; the code is on Me. |
| When a relay says no | Fall back to the full relay step with the refusal shown, as today. |

## Slices

- [ ] **S1 · One-screen join.** A new user with an invite sees: who invited
  them, a name field, **join**, and "your messages will be held at
  `<relay>` · change". Join asks the relays for a mailbox, saves the profile
  and adds the inviter. A refusal, or an invite with no relays, lands on
  the existing relay step. Setup without an invite is unchanged.
- [ ] **S2 · Land in the chat.** After join, open the conversation with the
  inviter, composer focused.
- [ ] **S3 · Run it.** `web/e2e`: a fresh browser opens a link and sends a
  first message. Then the deployed secret-santa link, by hand.

## Non-goals

- Anything new in the link (name, device label, flags, per-invite tokens).
- The inviter supplying the newcomer's details over a message.
- Changing the flow for a user who is already set up (the confirm card stays).
