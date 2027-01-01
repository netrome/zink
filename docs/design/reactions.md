# Emoji reactions

> **Status: landed with project 17 (2027-01-01).** Client convention, not
> protocol: nothing here touches `zink-protocol`, the relay or a hashed
> struct. The implementation is `crates/zink-client/src/client/reactions.rs`.

A reaction is an ordinary message whose body is a line of text in a fixed
form. A client that knows the form draws an emoji on the target message; any
other client shows the line as it is, and it still reads as what happened:

```
👍 to "So here's the plan, 1. you enter the rea…" zink:msg:<id>
```

This document is what another client needs to read and write reactions the
same way: the form (§1), how a set of reaction messages becomes what stands
on a message (§2), what a reaction should not do (§3), and why it is shaped
like this (§4).

## 1. The form

```
<emoji> to "<quote>" zink:msg:<id>      add
<emoji> fro "<quote>" zink:msg:<id>     take back
<emoji> to zink:msg:<id>                the quote is optional
```

The parts are separated by single spaces.

- **`<emoji>`** — what is reacted with: 1 to 64 bytes of UTF-8 with no
  whitespace, control or alphabetic character. `👍`, `🇸🇪`, `1️⃣` and `+1`
  qualify; `lol` does not. It is not required to be exactly one emoji:
  telling that needs grapheme segmentation, and a reader that disagreed with
  the writer about it would drop the reaction.
- **`to` / `fro`** — add, or take back. Fixed words, never translated.
- **`"<quote>"`** — for people reading the line in a client that does not
  know reactions. A reader checks only that it starts and ends with `"` and
  otherwise ignores it: it may contain spaces and quotes, and it need not
  match the target. A writer puts in the first 40 characters of the target's
  text, whitespace runs flattened to one space, followed by `…` when cut. It
  is left out when the target has no text. When the target is itself a
  reaction, the quote is that reaction's emoji alone.
- **`<id>`** — the target's message id (32 bytes) as base64url without
  padding: 43 characters.

A body is a reaction only when **all** of this holds; otherwise it is plain
text, and that is never an error:

- the whole body matches the form, from the first byte to the last;
- it is valid UTF-8 of at most 512 bytes, with no control character (so no
  newline);
- the message carries no blobs (with an image attached, the text is a
  caption).

Anyone can type the form by hand. That is reacting: the message is
attributed to its verified sender like any other.

## 2. What stands on a message

Reactions are read per conversation, from the messages a device holds there.

1. Take every message that is a reaction and whose target is held in the
   same conversation. One whose target is missing, or lives in another
   conversation, is **unattached** and takes no part.
2. Group them by (person, target, emoji). The person is the reader's own
   belief about who holds the sending key (§4).
3. In each group the message with the highest Lamport `logical` wins; equal
   values are settled by the higher message id.
4. If the winner says `to`, that person's emoji stands on the target. If it
   says `fro`, it does not.

A person may have several emoji standing on one message. What stands on a
target is listed oldest first, by the winner's (`logical`, id).

The message that won with `to` *is* the reaction as far as ids go: a
reaction to a reaction targets that message. Nothing more is needed for
that; step 1 attaches by id whatever the target is. When a reaction is
taken back, what stood on it is no longer reachable and goes with it.
Adding the same emoji again is a new message and starts bare.

This needs no agreement between devices. Two devices that hold the same
messages and cluster keys alike compute the same result; a device missing
some of them computes from what it has, and catches up when they arrive.

## 3. What a reaction should not do

These are client policy, and what zink's own clients do:

- A reaction is **not a row** in the chat. Attached, it shows on its target;
  unattached, it shows nowhere unless the user asks for it.
- It does **not count as unread**, does not become a chat's preview line,
  and does not move the chat up the list.
- It **notifies** only when it is a `to` on an ordinary message that one of
  the reader's own keys sent. A `fro` never does, nor does a reaction to a
  reaction.
- Nesting is **bounded where it is drawn**. A peer can chain reactions to
  reactions without end; zink's app carries eight levels below a message to
  its UI and no more.

## 4. Why this shape

**A text body, not an op frame.** zink already has a machine-readable
carrier riding sealed bodies (`zop\0`, [lens-sync.md](./lens-sync.md) §3).
It was made for a device's own state and renders as nothing by design. A
reaction is something said in a chat, so the failure mode worth having is
the opposite one: a client that does not know it shows a line of text. That
also keeps reactions entirely out of the protocol — a body is opaque bytes
to everything below the client.

**`logical`, not per-sender `seq`.** An add made on a laptop and taken back
on a phone come from two sender keys, and `seq` orders only one key's
messages. `logical` is one more than the highest among a message's parents
(SPEC §4), so a removal that saw the add always outranks it, whichever
device sent either.
Two that crossed in flight have no true order; the id tie-break picks one,
and picks the same one wherever both are held. No wall clock is read.

**The person is local belief.** Keys are the only identifiers; who holds
them is each reader's clustering. So the fold groups by the reader's own
view: the reader's own keys are one person, a contact's keys are one
person, an unknown key stands for itself. Two readers who cluster
differently may count differently, and neither is wrong.

**The quote is never read.** It could be forged to misquote the target.
Since a client that knows reactions trusts only the id and draws the
reaction on the real message, a false quote changes nothing there; in a
client that shows the line as text it is as trustworthy as any other text
the sender typed.

**Strict whole-body match, small bounds.** A message that merely mentions
`zink:msg:` in passing must stay a message, so nothing is searched for
inside a body. The size and emoji bounds keep parsing cheap on hostile
input; parsing returns "not a reaction" and never fails.
