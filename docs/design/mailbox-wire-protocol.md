# Design: Mailbox Wire Protocol

The concrete wire messages for the mailbox ops of
[mailbox-rendezvous-push.md](./mailbox-rendezvous-push.md) §5, pinned just-in-time for
slice A4. Downstream of [SPEC.md](../SPEC.md).

Status: **resolved for MVP.**

## Transport

- **ALPN `zink-mailbox/1`** on the relay's iroh endpoint. The protocol generation is
  in the ALPN, so incompatible speakers never exchange frames; individual objects
  still carry their own `version` tag (SPEC §10).
- **One request per bidirectional stream.** Client opens a bi-stream, writes one
  encoded `MailboxRequest`, finishes; relay replies with one `MailboxResponse` and
  finishes. QUIC stream FIN provides the message boundary — **no length-prefix
  framing**. Streams are cheap; a client opens as many as it has requests.
- **Size caps:** requests ≤ 1 MiB, responses ≤ 16 MiB (`read_to_end` limits).
  Operator policy may lower them; the constants live in `zink-protocol::mailbox`.
- **`fetch` is paginated.** A single response carries at most `MAX_FETCH_PAGE_BYTES`
  (< the 16 MiB response cap) of envelopes — always at least one, so a mailbox never
  wedges. Items are cursor-ascending; the client resumes with `fetch(after = last
  cursor)` and repeats until a page returns empty, acking each page so storage is
  released as it drains. Without this, a mailbox larger than 16 MiB (≤1024 items ×
  ≤1 MiB) would exceed the client's read limit before it could ack — undrainable until
  TTL. The relay bounding the page is what makes the "responses ≤ 16 MiB" cap
  actually honorable.
- **Auth is the connection** (design doc §5): the relay reads the peer's key from the
  iroh connection. `register` / `fetch` / `ack` operate on *the caller's own* mailbox —
  there is no way to name another key's mailbox. `deposit` is open to any connected
  peer (gating deferred; rendezvous doc §5).
- **Registration may be refused (R1).** *Whether* a relay hosts a mailbox for a key is
  **operator policy** (SPEC §5.3), and a relay answers `Error { refused }` when it
  declines — an allow-list it isn't on, or the relay at its mailbox ceiling. Refusing
  honestly rather than acknowledging is the point: a false `Registered` leaves the
  caller waiting forever on mail that will never be stored, which is exactly the
  "never a false acknowledgment" rule that governs `Deposited`. A refusal is
  **terminal for that relay** — retrying gets the same answer, so a client surfaces it
  rather than looping. Refusal applies to `register` only; deposits *into* an already
  registered mailbox are unaffected, so a stranger can still reach your friend on your
  relay (which is what makes one-way adds work).
- **The nudge (live delivery, C4b).** The relay MAY open **zero-length uni streams**
  on a connection whose peer holds a registered mailbox — one per deposit addressed
  to it. The stream itself is the signal (no payload, no framing); clients SHOULD
  treat one as a fetch hint and run their normal `fetch`/`ack` drain. Additive:
  clients that never `accept_uni` are unaffected. Best-effort: a lost nudge costs
  nothing — the mailbox holds the envelope and fetch-on-foreground remains the
  backstop. A malicious relay can at worst nudge spuriously (= a fetch that finds
  nothing). Rationale and the rejected envelope-push alternative:
  live-delivery.md §3.
- **The wake (project 12).** `Register` carries an optional **wake URL**; the
  relay stores the latest one per mailbox (`None` clears it) and answers
  `Registered { wake_accepted }`. The relay sends that URL **one POST with no
  body** when a deposit for the mailbox is left undrained:
  - no live connection for the key when the deposit lands: at once;
  - a live connection: it is nudged as above, and the wake goes out only if
    an envelope deposited at or before that one is still unacked after a
    grace period (`DEFAULT_WAKE_GRACE`, 5 s). A socket frozen by a sleeping
    phone looks alive to the relay, so "connected" is not proof of delivery;
  - a deposit that lands while a wake is already pending for the mailbox is
    covered by it; once the earlier deposits are drained, later ones get
    their own grace;
  - a deposit that did not newly store anything (a sender's retry, an
    unregistered recipient, a full mailbox) schedules nothing;
  - best-effort: a failed wake is not retried. A `410 Gone` answer makes the
    relay forget the URL; the device's next `Register` restores one.

  **`WakeUrl` is opaque to the protocol:** a non-empty string of at most
  `MAX_WAKE_URL_BYTES` (4096), enforced at decode. Only the relay reads it
  as a URL. **Which URLs a relay contacts is operator policy**, because the
  URL is client-supplied: the shipped relay defaults to `https` on public
  addresses with no redirects (`--wake public`), and can be restricted to
  named hosts (`--wake-hosts`), switched off (`--wake off`), or opened to
  `http` and private addresses for local testing (`--wake dev`). A relay
  whose policy refuses the URL **still registers the mailbox** and answers
  `wake_accepted: false`: it must not let a device believe it will be woken.
  The wake URL is a bearer capability and is redacted from logs.
- **Untrusted relay, bounded client.** The client drives the drain loop, so it must
  assume a hostile relay: it abandons a relay that returns a non-advancing `fetch`
  page (cursor ≤ the one requested), rather than looping on its input forever. (A
  hostile relay can still stream unbounded *advancing* pages; recv accumulating into
  bounded memory regardless is future hardening, not MVP-critical at friends-scale.)
- **Envelope-version evolution ⚠️.** Because responses embed *structured* envelopes
  (not opaque per-item bytes), a future envelope version that changes the BORSH shape
  fails decoding of the **whole** `MailboxResponse` — re-wedging the mailbox for a
  client too old to parse it. Fine while only v1 exists; when a wire-incompatible v2
  is needed, either bump the ALPN generation (`zink-mailbox/2`) or carry envelopes as
  opaque length-delimited bytes so old clients can skip unknown versions per item. A
  client also **acks envelope versions it cannot parse** (deleting them unread from
  its own mailbox) so an unparseable item can't wedge the drain — acceptable because
  the mailbox is per-device and an item this device can't read is undeliverable to it
  anyway.

## Messages (BORSH, versioned)

```
MailboxRequest  { version: u16, op }           // version 2
  op: Register { wake: Option<WakeUrl> }
                                    // create/refresh the caller's mailbox;
                                    // replace (or clear) its wake URL
    | Deposit { envelope }          // store a MessageEnvelope for its recipients
    | Fetch   { after: cursor }     // envelopes deposited after this cursor
    | Ack     { up_to: cursor }     // drop delivered envelopes ≤ cursor

MailboxResponse { version: u16, result }       // version 2
  result: Registered { wake_accepted: bool }
                                                 // true: a wake URL was given
                                                 // and this relay will POST it
        | Deposited { id }                       // message id — idempotency receipt
        | Envelopes { items: [ {cursor, envelope} ] }
        | Acked
        | Error { code: malformed | internal | refused }
```

⚠️ `refused` was appended to `MailboxErrorCode` in place at v1 (R1). BORSH tags enum
variants by index, so a pre-R1 client decoding it fails the whole response rather than
reading an unknown code — acceptable only because every install is ours. The *next*
such addition should ride a `MailboxResponse` version bump instead: since per-type
versioning landed, `MailboxResponse` can move to 2 and accept `{1, 2}` on its own,
without disturbing `MessageCore` or anything else (SPEC §10).

**Version 2 (project 12)** changed `Register` and `Registered` in place. Version 1
is not accepted alongside it: BORSH tags a variant by index, so a unit `Register`
and `Register { wake }` cannot be told apart within one decoder, and every install
was still ours. A v2 relay answers a v1 request `Malformed`, in a v2 response the
v1 client cannot decode, so an old client sees an unsupported-version error:
relays and clients upgrade together.

- **Cursor** = per-mailbox monotonic deposit index (relay-local, meaningless across
  relays). Each fetched item carries its cursor so the client acks precisely.
- **Dedup / idempotency:** a deposit whose message id is already present in a mailbox
  is a no-op; the response is `Deposited { id }` either way, so sender retries are safe.
- **Recipient indexing:** the relay decodes the envelope and indexes it under each
  `core.recipients` key **that has a registered mailbox** here. Unregistered
  recipients are skipped (no storage for keys that never registered — spam surface);
  registration-on-first-connect makes this invisible in practice.
- **The relay does not verify signatures** — it is untrusted either way, verification
  is the recipient's job, and staying signature-blind keeps it dumb (it must decode
  the envelope only to read `recipients`).

## Decisions

- One-request-per-stream over length-prefixed multiplexing — simpler, QUIC-native.
- Cursor-based ack (not per-id) — matches the drain pattern; per-id ack can be added
  as a new op if a client ever needs selective ack.
- Deposit to zero registered recipients is a silent no-op (best-effort, tenet 6).
- The wake is a URL the relay POSTs, not a push the relay sends: push-service
  credentials are tied to an app build, and a relay is interchangeable. The POST
  is empty so that content cannot ride a push even by mistake.
- Wake on "undrained", not on "disconnected": the relay cannot tell a live
  connection from a frozen one, and waking on every deposit would push at
  healthy clients for every message of an active chat.
