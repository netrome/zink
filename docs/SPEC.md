# zink — Protocol Specification

A small, p2p-first chat protocol and app built on [iroh 1.0](https://www.iroh.computer/blog/v1),
for me and my close friends. Specifies the **protocol building blocks**, the
**high-level system components**, and the feature set. It is a protocol first,
with clients and relays as independent implementations.

Read [DESIGN-PHILOSOPHY.md](./DESIGN-PHILOSOPHY.md) first — this document is
downstream of it.

Status: **living document.** It describes the protocol *as it currently is* —
normative sections carry no history. Resolved decisions, with dates, rationale,
and links to the design docs that argued them, accumulate in §11; past states
of any section live in git (the MVP-era spec is the tree at the project-1
close, 2026-07-26).

---

## 1. The core model in one paragraph

A person is a **fluid set of keys**, linked by signed **attestations** ("this key is
also me" / "this key is Alice"). There is no permanent identity key and no global
account. Each client maintains its own belief about which keys belong to whom, like a
contact list, and can revise it manually at any time. A **conversation** is a
content-addressed **DAG of messages** rooted at a genesis message; there is no
separate notion of a "group" — a message is simply **fanned out** to the set of keys
the sender chose, its body encrypted once and the body-key sealed per recipient.
Membership, names, and grouping are local interpretations layered on top of keys and
hashes. Offline delivery and notifications go through untrusted, interchangeable
**relays/mailboxes** that only ever see ciphertext.

Everything below elaborates that paragraph.

---

## 2. Terminology

| Term | Meaning |
|---|---|
| **Key** | An iroh keypair = one device / one `EndpointId`. The only cryptographic identifier. Ed25519. |
| **Person** | A *local* clustering of keys, via attestations you trust. Not a protocol object. |
| **Petname** | A *client-level* label you assign a person (the term of art for a locally-assigned, observer-specific name). **Not a protocol object** — becomes a `name` attestation only if you choose to broadcast it. |
| **Attestation** | A signed, *advisory* claim linking keys or naming them; shared **by request**, never broadcast. |
| **Conversation** | A DAG of messages rooted at a genesis message; identified by the genesis hash. |
| **Message** | A content-addressed (BLAKE3) signed object; its hash is its id. |
| **Content-key** | Random per-message symmetric key; encrypts the body once. Sealed per recipient. |
| **Recipients** | The keys a sender chose to fan a message out to. Recorded, signed, advisory. |
| **Mailbox** | Relay-hosted store of E2E-encrypted messages/blobs for an offline key. |

---

## 3. Identity

### 3.1 Model

- A person = a set of keys. **No** mandatory long-lived "identity key."
- Keys are linked by **attestations** you and your contacts sign and share on request.
- "Who is Alice" is **your local belief**, not a global fact. Manual override always
  wins over any received attestation.

### 3.2 Attestations (one primitive, several uses)

A signed statement, shared with contacts on request, treated as *advisory input*:

```
Attestation {                          // id = BLAKE3(borsh(...)); sig is Ed25519 over the id
  version:   format tag                // §10 protocol/format version (like every hashed object)
  attester:  key
  subject:   key
  claim:     name <label> | avatar <blob-ref> | same-person-as <key> | negative
             | device-label <label>
  revision:  u64                        // supersession counter — see below
  sig
}
```

Uses, all the same primitive:

- **Add my own device** — sign `same-person-as` linking a new key to an existing key
  of mine ("this key is also me"). A link is **strongest when mutual** (both keys sign
  each other); the usual pairing — the one-way recognize act run once in each
  direction (§3.6) — produces exactly that, and clients should weight mutual links
  above unilateral ones. Direction matters: a vouch *from* a key you already trust is
  the load-bearing evidence, while a lone key asserting "your trusted key is also me"
  is structurally just a claim, trusted only as much as its attester — never the
  basis for clustering on its own. *(Revised 2026-07-19 with the multi-device design:
  pairing is a composite of two independent one-way acts, not a handshake —
  [multi-device.md](./design/multi-device.md) §3.)*
- **Vouch for a contact** — sign that some key is the person I call Alice.
- **Repudiate** — a `negative` claim: an *active* disavowal ("I do not / no longer
  recognise this key") that propagates so others can act on it (§3.4 relies on this).
- **Profiles / third-party profiles** — `name` / `avatar` claims, self-asserted or
  about others. This is what makes "everyone can set profile pictures for other
  people" work: clients aggregate contacts' claims, weighted by trust, and show
  *"your friends call them …"*.
- **Label my device** — a self-issued `device-label` ("phone", "laptop") beside the
  person-level `name`, so one string never carries both ("mårten laptop"). It names
  the device, never the person; supersession is per claim kind, so renaming the
  person never disturbs the label. Person-name drift across one person's devices is
  legitimate (profiles are per-device and never sync) and resolves by revision and
  agreement like everything else.

**Supersession — one mechanism.** The highest `revision` wins, scoped per
`(attester, subject, claim-kind, + the linked key for same-person-as)`. So bumping
your avatar never disturbs your name, and linking a second device never unlinks the
first. There is **no separate `revoke`**: to withdraw a claim you supersede it with a
higher-`revision` `negative` — active disavowal that travels, rather than silence that
doesn't. **The voiding rule** (sharpened 2026-07-21, web-of-trust.md §4): a claim by
K that *binds* key L — a `name` about L, or a `same-person-as` link whose linked key
is L — is void while K's `negative` about L stands at a strictly higher revision.
Deliberately cross-kind (the negative at `(K, L)` voids the link living at
`(K, K, same-person-as L)`), and per-attester: revisions are each attester's own
counter, so nobody can outbid anyone's claims but their own. A yet-higher positive
claim restores — supersession stays one mechanism, with no revocation state.

On the wire, attestations link **key → key**. A human label enters the protocol
*only* as a broadcast `name` attestation. The label you assign but keep to yourself —
your **petname** for a person — is a pure client convention the core protocol never
sees; broadcasting it is exactly what turns it into a `name` attestation.

### 3.3 Name resolution = the addressing layer

Sending "to Alice" means: resolve the petname "Alice" → the set of keys you
currently believe are Alice (your attestations + trusted contacts' attestations +
manual overrides), then fan out to those keys. A repudiated key drops out of the set.
The petname→cluster binding is your local convention; the resolution to keys uses
trusted attestations. **Identity resolution and message addressing are the same step.**

### 3.4 Recovery is social, not cryptographic

Losing a key forks your identity. You and an attacker can both claim to be you; the
protocol does not arbitrate — and deliberately offers **no cryptographic recovery
anchor** (it would add complexity and contradict the philosophy). You call a friend
out-of-band; they re-attest which key is really you, mark the other `negative`, and
share it — their clients stop routing your messages to the bad key.

### 3.5 Identity discovery: the "who is this?" query

There is a **single identity primitive**: a `who-is-this(key)` request, answerable by
**yourself** (return your self-attestations) or by **anyone else** (return their
attestations about that key). You send it to your contacts; each answers at
discretion. Default reach is **1 hop** (your direct contacts); a contact may forward
to theirs within a small hop limit, as their own choice.

Anyone can claim anything about anybody, so **your social graph is your trust
boundary** — and *ranking* those claims is client policy: weight a close friend over
an acquaintance, require agreement from N contacts, prefer self-asserted over
third-party, automatically or manually. This is where clients differentiate while the
protocol stays tiny.

Because there is no broadcast channel, **default privacy is structural**: an outsider
has no path to your attestations unless someone in your circle chooses to relay one.

### 3.6 Onboarding: the contact / pairing record (QR)

Adding a contact and pairing your own next device use the **same artifact**: a client
renders a QR / link encoding your **rendezvous record** —

```
ContactRecord {
  keys:          [key]              // the publishing device's key first; any
                                    // further keys are advisory identity
                                    // evidence, never addressing (§11)
  attestations:  [Attestation]      // self-attestations (name, avatar, same-person-as links)
  relays:        [RelayEntry]       // the publishing device's relay services:
                                    //   mailbox    — dial string (deposits/drains)
                                    //   relay_url  — the same service's iroh relay
                                    //                URL (optional; peer dial-by-key)
}
```

Scanning it gives the other side everything needed to reach and render you: whom to
fan out to, how to display you, and — crucially — **which relay(s) hold your mailbox**
when you're offline. This is the rendezvous answer for *both* states: a device homes
to its relays' iroh relay URLs, so a peer holding your record reaches you **by key**
while you're online (relay-coordinated — signaling via your relay, holepunched to a
direct path, relayed as encrypted fallback; no discovery service involved), and
`mailbox` is how a sender finds your inbox when you're not. An entry without a
`relay_url` is mailbox-only knowledge: deposits work, dial-by-key doesn't. Pairing
your own next device uses this same artifact, **one direction at a time**: the device
to be recognized shows its ordinary record; the recognizing device scans, confirms
the fingerprint, and signs a `same-person-as` link ("recognize this device as me" —
the shown side is passive). Run once in each direction — the usual case — this
yields the **mutual** link clients weight highest (§3.2); a deliberately one-way
recognition is legitimate and receive-only (multi-device.md §3). It's also the
natural place to later hand over an initial capability grant (§8) so a new contact
can message you from the start.

**Relays bind to the publishing device.** A record's `relays` are the rendezvous
of the device whose record it is — never of any *other* key the record lists. A
person's devices need not share relays, so relays for a key resolve only through
that key's own records, and a key with no routable record of its own is honestly
unroutable (§11).

**Freshness.** `relays` is the rendezvous anchor for offline delivery, so it must stay
reasonably current. It propagates lazily — via the QR at add-time (a re-scan updates the
stored record in place) and `who-is-this`, including the automatic *subject-refresh* a
client runs over already-live channels; senders re-resolve owed deliveries against
current records rather than pinning dial strings (both: design/relay-lifecycle.md). A
version hint piggybacked on messages remains a possible future addition (§11 gate). A
device keeps an abandoned relay alive for a grace period; brief mis-delivery windows are
tolerated (best-effort, tenet 6).

---

## 4. Conversations & messages

### 4.1 Conversation = genesis-rooted message DAG

- Identified by the hash of its **genesis message**. The genesis's own content is its
  de-facto identifier — no separate group id or nonce field. Byte-identical geneses
  (same sender, recipients, body, tick) are *by definition the same conversation*: a
  harmless idempotent merge, not a collision to defend against. A client wanting two
  identically-framed but distinct conversations just varies the body (e.g. a title) or
  drops in its own nonce there — at the client layer.
- A **message** is content-addressed; its BLAKE3 hash is its id.
- Every message points to its **parents** — the sender's current known *heads*
  (messages with no known successor). This forms the causal DAG.

The signed, hashed **core** (identical bytes for every recipient → one shared id):

```
MessageCore {                          // id = BLAKE3(borsh(MessageCore)); sender signs those 32 bytes
  version:       format tag            // §10 protocol/format version
  conversation:  genesis id | null     // null in the genesis itself; else the genesis's id
  parents:       [message hash]        // current heads at send time ([] in the genesis)
  recipients:    [key]                 // who this was fanned out to (advisory, but signed)
  sender:        key
  seq:           u64                   // per (sender, conversation), 0-based (sender's first msg = 0)
  logical:       u64                   // Lamport = 1 + max(parents.logical); 0 in the genesis
  timestamp:     wall-clock hint       // display only, never trusted for ordering
  body:          ciphertext            // encrypted ONCE with a random content-key
  key-commit:    BLAKE3(content-key)   // binds the id to the key → "same id ⇒ same content" (§6)
  blob-refs:     [ {hash, kind: thumb|full, key-commit: BLAKE3(blob content-key)} ]   // §7
}
```

**Genesis message:** `conversation = null`, `parents = []`, `seq = 0`, `logical = 0`;
its own id becomes the conversation id every later message carries. This breaks the
circularity — the genesis cannot contain its own hash.

Transport envelope (**not** part of the id; per-recipient parts live here):

```
MessageEnvelope {
  version:        format tag           // transport framing evolves independently of the core
  core:           MessageCore
  sig:            Ed25519 by `sender` over the id (= BLAKE3(borsh(core)))
  key-wraps:      [ {recipient: key,
                     sealed: [ {ref: "body" | blob-hash, sealed-key} ]} ]   // one wrap per encrypted object
}
```

Because the per-recipient `key-wraps` sit outside the hashed core, **everyone derives
the same message id**, so `parents` and the DAG hold across all recipients. `sealed` carries one wrapped content-key per encrypted object — the
body plus each blob (a thumb+full image → three). The **envelope is the unit of
delivery**: a sender deposits it once per distinct recipient-relay, and a relay indexes
it under each recipient device-key it hosts (see `docs/design/mailbox-rendezvous-push.md`).

### 4.2 There is no "group" — only fan-out

A 1:1 chat and a group chat are the same thing: a message fanned out to a set of
keys. "Membership" is not a protocol object — it is each client's local
reconstruction from the `recipients` lists it has seen, plus its own key→person
clustering. `recipients` is a signed, durable record of who the sender actually sent
to (hence who could see it), but it **enforces nothing**.

Anyone can fan out to anyone, so unsolicited contact is possible by design: **the
social graph is the spam boundary.** Delivery from non-contacts is surfaced or
filtered by client policy (and by relay policy, §5.3); capability-based gating (§8)
can be added later — introduced then as a versioned envelope field, not reserved now.

### 4.3 Ordering (tenet 7)

Two small integers, different jobs, plus the DAG:

- **`logical` (Lamport):** lets a client linearize *any subset* of messages
  consistently with causality by sorting on `(logical, tiebreak-by-id)` — works even
  with a partial view, without walking the whole DAG. This is the linear **default view**.
- **`seq` (per `(sender, conversation)`):** completeness / gap detection. Scoped to
  the conversation so contiguity is meaningful — a global per-sender counter would
  show spurious "gaps" that are just the sender's messages in *other* chats, and
  would leak cross-chat volume. `seq` gaps — plus a peer advertising its latest `seq`
  per conversation at connect/sync time — reveal when you're missing a sender's
  *newest* messages, which dangling parent pointers alone cannot.
- **`parents`:** source of truth for **concurrency**. Multiple heads = "these
  messages crossed in flight," real data that advanced clients *may* choose to show.

Wall-clock `timestamp` is a display hint only.

### 4.4 Membership is local (tenet 3)

Anyone can send to anyone; you cannot prevent Bob from including Charlie. There is no
membership consensus and no enforced removal. "Add/remove," "who's in this chat," and
"should the newcomer see the backlog" are all resolved by **local discretion**: who
you send to, and what history you choose to serve (§5.2).

---

## 5. Delivery & sync

### 5.1 Two interaction patterns (no gossip plane)

Everything runs over iroh connections — direct when a path exists or holepunches,
relayed (still end-to-end encrypted QUIC) through a party's relay when it doesn't,
and always relay-routed for browsers — in two shapes:

- **Fan-out (push):** deliver a message/blob to the recipient keys you chose —
  reliable, acked, parked in the recipient's mailbox if offline. **Per recipient
  device, direct when reachable, mailbox when not:** the sender pushes the
  envelope peer-to-peer and skips that device's mailbox entirely once the
  recipient acks a durable store, so an online conversation leaves the relay
  nothing to see; any failure falls back to the deposit (D5,
  `docs/design/direct-delivery.md`). Blob bytes go the same way — pushed to the
  recipient device before the envelope that references them, with the
  recipient's relay cache as the fallback when the device does not take them
  (§7). Reachability *is* the routing signal — nobody is ever asked whether a
  peer is online. Presence ("the user is here") is a separate fact that a
  device volunteers to the peers it chose: `Here{ttl}` on the peer sync
  ALPN, believed for the TTL, never deposited in a mailbox
  (`docs/design/presence.md`).
- **Request/response (pull):** content-addressed `get` / `get-successors` for history
  and blobs, and the `who-is-this` identity query (§3.5) — each served at the
  answering peer's discretion.

At friend/family scale, epidemic **gossip buys nothing**: delivery is already
per-recipient fan-out (§4.2), and identity/profile discovery is pull-based (§3.5).
There is **no gossip plane in the core**; `iroh-gossip` stays an optional future
optimization for swarms large enough to want it.

### 5.2 History sync = one primitive, best-effort (tenet 6)

A single content-addressed mechanism, used identically for **a new member requesting
backlog** and **your own new device catching up** — device sync *is* peer sync:

- `get(hash)` — fetch a message/blob by hash (bodies are identical for all recipients).
- `get-successors(hash)` — fetch known children of a message.
- **Gap signals:** a referenced parent you don't have, or a `seq` gap.
- **Serving is discretionary** — a peer serves what it has and what it *chooses* to.
  This is also how backlog privacy works (don't want the newcomer to see old
  messages? don't serve the parents).

**There is no cryptographic difference between your new device and a new member** —
both need *someone holding a message's content-key* to **re-wrap** it to their key
(cheap — no re-encryption of the body). The content-key is symmetric and shared, so
*any* recipient of a message can re-wrap it for anyone; nothing privileges your own
devices. In practice your own devices re-wrap for each other (trust + they hold your
full history), but a friend who was in the conversation could re-wrap for your new
device just as well. The only gate is **willingness to re-wrap**, i.e. the same
serving discretion as everything else — no shared "family key" exists.

**Why this is safe:** re-wrapping is not a new leak — a recipient could always just
re-send the plaintext; re-wrap is merely the efficient form of that same inherent
capability. Backfill is never guaranteed complete, and the DAG makes incompleteness
visible.

### 5.3 Offline delivery & notifications (foundational, not a late feature)

- **Mailbox:** when a recipient key is offline *or unreachable*, its envelope is
  parked in a relay-hosted mailbox until the device reconnects. Untrusted for
  content. A recipient that took the message directly (§5.1) is never deposited
  to at all — the mailbox is the fallback the tenets say it should be, not the
  common path.
- **Mailbox auth (protocol) vs. retention (policy).** Mailbox ops run over an
  **authenticated iroh connection**, so the relay already knows the connected peer's
  key: reading/deleting your mailbox just requires the connection key to match the
  mailbox key — no separate challenge (a signed challenge is only the stateless/HTTP
  fallback). This stops anyone draining or deleting another key's mailbox. *Who may
  deposit*, **who may register a mailbox at all**, retention windows, rate/size caps,
  and whether to keep messages from non-contacts are **relay-operator policy**, not
  protocol. A relay that declines to host a key says so (`Error { refused }`) rather
  than acknowledging a registration it won't honour — the same "never a false
  acknowledgment" rule as `Deposited`. Declining is not enforcement: the key simply
  uses a relay that will have it, and relays are interchangeable by design.
- **Wake-on-message:** a connected client holds a live connection to its relay(s)
  and is nudged over it on each deposit ("forward-now"). For a device that is not
  draining, `register` may carry a **wake URL**: an opaque, bounded string to the
  protocol, a URL to the relay. When a deposit for that mailbox sits undrained, the
  relay sends the URL **one empty POST** — no body, no sender, no count. The device
  wakes, authenticates, pulls, and decrypts as on any other fetch. What answers the
  URL is outside the protocol: typically a **push gateway** that turns the POST into
  a platform push (FCM, Web Push) — an unavoidable non-p2p dependency, and a role
  separate from relays. Whether a relay contacts a given URL is **relay-operator
  policy**; a relay that will not says so in its `Registered` answer
  (`wake_accepted: false`) and hosts the mailbox regardless. The wake URL is a bearer
  capability: whoever holds it can wake the device, so a client gives it only to
  relays it registers with. *(Project 14; the native client's foreground service
  remains until that project's app slices replace it.)*
- **Retention bounds recoverability.** Peer-to-peer backfill is the *primary* path;
  relay retention is a reluctant, TTL-bounded fallback for offline delivery, kept as
  minimal as possible.

---

## 6. Encryption (envelope / hybrid)

- **Body, encrypted once:** a random **content-key** (symmetric AEAD) encrypts the
  message body. The body ciphertext is identical for all recipients → stable content
  hash → working DAG. Same scheme for blobs (§7).
- **Content-key, sealed per recipient:** static **sealed-box** to each recipient key.
  iroh keys are Ed25519; sealing uses the standard **Ed25519→X25519** conversion (use a
  vetted implementation — clamping / low-order-point footguns; never hand-rolled), and
  the message id is signed with the Ed25519 key. One key per device, two uses.
- **Self-wrap convention (2026-07-12):** senders also seal each content-key **to their
  own key**, *without* listing themselves in `recipients` — key-wraps live outside the
  hashed core, so ids are unaffected and recipients see no difference. This is what
  lets a device reopen its own stored copy when rendering history (everything at rest
  stays ciphertext). A client convention, not protocol: a client that skips it only
  loses its own history. **Send-to-self (recorded 2026-07-19, D3c)** is the
  multi-device extension of the same idea: a sender's *other* recognized devices are
  appended to every message's signed `recipients` and deposited to like any recipient
  (multi-device.md §5) — your devices are honest conversation members, joined by your
  own signature; the sending device itself stays unlisted, covered by its self-wrap.
- **Key commitment (non-committing-AEAD fix):** common AEADs (XChaCha20-Poly1305,
  AES-GCM) are **not** key-committing — a malicious sender could craft one ciphertext
  that decrypts to *different* valid plaintexts under two content-keys, seal a different
  key to each recipient, and yield conflicting messages **sharing one id**, silently
  breaking "same id ⇒ same content" (the invariant the DAG rests on). We commit the
  content-key in the hashed core (`key-commit`, and per-blob in `blob-refs`). A
  recipient unseals its key and **checks it against the commitment before trusting the
  message**; since the commitment is inside the id, only one content-key is valid, so
  all recipients decrypt identical content or reject.
- **Conscious tradeoff:** static sealing means **no forward secrecy** (harvest-now/
  decrypt-later exposure, as with any EC scheme). Accepted for a friends app that
  retains history anyway; still categorically better than a third-party service that
  may hold your plaintext or a backdoor. Ratcheting can replace the sealing layer
  later without touching the DAG or the envelope shape.
- **Relays see ciphertext + metadata only** — the plaintext core (`sender`,
  `recipients`), envelope sizes, and timing; never the body. `recipients` must be
  visible to route; `sender` could later move into the body to reduce this.

---

## 7. Images & blobs

- **iroh-blobs** (BLAKE3, content-addressed).
- Encrypt each image **once** with a random content-key; address by ciphertext hash.
  Fan out only the small **sealed content-key** per recipient (via the envelope's
  `key-wraps`) — media stays O(1) in storage, O(recipients) in a few hundred bytes.
- Send **two blobs**: a small encrypted **thumbnail** (instant preview) + **full-res**.
- Relays may **cache encrypted blobs** (TTL / size cap) so a recipient can fetch even
  after the sender goes offline.
- **Referent before reference:** a sender SHOULD make a blob fetchable at a
  destination (pushed to that recipient-relay's cache) *before* the referencing
  envelope is deliverable there. A blob without its envelope is inert; an envelope
  without its blob is a blank image. Recipients MUST still cope with a blob that is
  not (yet) fetchable — relays evict, and senders fail mid-fan-out.

---

## 8. System components

```
┌──────────────────┐   direct QUIC — holepunched via relay rendezvous, or   ┌──────────────────┐
│   App client     │   encrypted-QUIC relayed when it can't (browsers, a    │   App client     │
│  (native + iroh) │◀──future second client, are always relay-routed) ─────▶│  (native + iroh) │
└────────┬─────────┘                                                        └──────────────────┘
         │  mailbox sync · blob fetch · live-delivery connection · homing + rendezvous
         ▼
┌────────────────────────────────────────────────────────────┐
│  Relay + Mailbox — ONE small binary, one service           │ ← untrusted; ciphertext
│   · mailbox ALPN (offline delivery, deposit/fetch)         │   + metadata only.
│   · encrypted blob cache (TTL)                             │   Interchangeable;
│   · live-forward to connected recipients (C4)              │   anyone can run one.
│   · embedded iroh relay server (D0b): peer rendezvous,     │
│     holepunch coordination, encrypted-QUIC fallback        │
│   · QUIC address discovery (QAD, De2): the STUN role       │
└────────────────────────────────────────────────────────────┘
```

*(**Shipped relay = all five, in one process.** A device's `RelayEntry` (§3.6) names one
service that both holds its mailbox and keeps it reachable by key — deliberately the same
binary, so "which relay do I use" has one answer rather than two, and the two addresses
cannot drift apart. The mailbox endpoint is itself homed on the embedded relay server, so
a client can reach the mailbox by key through the `relay_url` as well as at its socket
address — the only route for a client with no UDP. What the relay still does **not** host
is a **push sender**: it POSTs a device's wake URL (§5.3) and knows nothing of the push
service behind it; the credentials for FCM or Web Push live in a separate push gateway.
The browser client registers no wake URL yet, so it is usable only while open (ADR 0005).
Nor does it serve **HTTPS** — the embedded relay server speaks plain HTTP, which native
clients accept and browsers won't; a relay that browser clients should reach sits behind
the operator's reverse proxy, with an `https://` relay URL. **Corrected 2026-07-25:** this
paragraph previously said the shipped relay hosted neither an iroh-relay server nor a Web
Push sender, which D0b (embedded relay server) and De2 (QAD) superseded for the first half.)*

- **App client (native, Tauri v2):** the MVP client — Android + Linux desktop from
  one codebase. Native iroh: direct QUIC with hole-punching, relays only for
  introduction/fallback/offline. Holds keys, attestations, contacts, crypto, the DAG
  store, and UI.
- **App client (browser):** the same client and UI compiled to WASM, as a static
  bundle any HTTPS host can serve (ADR 0005) — the try-out client. Always
  relay-routed (a browser has no UDP), usable only while open, with keys and state
  in evictable browser storage.
- **Relay / mailbox / rendezvous:** small Rust binary; untrusted for content; minimal
  role — help peers *find and reach* each other (D0b), and retain messages for the ones
  who aren't there. **Anyone can run one**, and they are interchangeable — a user
  configures which relay(s) they use, and homing to **several** is the normal case, never
  one shared relay. I'll run one or two to start.

**Anti-spam (deferred).** The social graph is the boundary, and at friends-scale it
mostly self-enforces: only your contacts hold your device key (shared via QR). MVP =
relay rate/size caps + client-side filtering; **no relay-side gating, no economics**.
When spam becomes real, add **capability-based gating** (the sender presents an
unforgeable token you issued; the relay checks it without maintaining an allowlist) —
introduced then as a versioned envelope field, *not* reserved now. That is the first
rung toward optional **fungible personal tokens** (each person the sole clearing
authority for their own token — Chaumian-style, no global consensus). None built now.

> Capability-gating does **not** by itself buy graph privacy: the relay already reads
> `sender` and `recipients` from the plaintext message core (it needs `recipients` to
> route). Minimising that core — e.g. moving `sender` into the encrypted body — is a
> separate, later metadata-minimisation track.

---

## 9. Protocol building blocks (summary)

1. **Message** — content-addressed, signed core + per-recipient envelope; carries
   `conversation, parents, recipients, sender, seq, logical, timestamp, body, blob-refs`.
2. **Attestation** — signed, advisory, shared by request; links / names / repudiates keys.
3. **Local name resolution** — petname → trusted key-set; the fan-out addressing
   function; manual override wins.
4. **Delivery + sync** — per-key fan-out send (push, direct or mailbox); pull via
   `get` / `get-successors` / `who-is-this`, served at each peer's discretion;
   content-key re-wrap for backfill.

Everything else — grouping, naming, ordering-for-display, membership presentation,
custom conversation views — is **client policy/UX**.

---

## 10. Encoding & versioning

- **BORSH** for all hashed/signed objects. Content-addressing requires a
  **canonical, deterministic** encoding (identical bytes on every implementation →
  identical hashes); BORSH is designed for deterministic serialization-for-hashing.
  (Protobuf and bincode are unsuitable for the hashed objects.)
- BORSH is not self-describing, so **every object begins with an explicit `version`**
  tag; unknown future versions are ignored or surfaced, never misparsed.
- **Versions are per type, not global** *(2026-07-26)*. Each versioned object owns
  its own current number and its own set of accepted numbers, so a change to one
  never forks the others: `ContactRecord` can move to 2 and accept `{1, 2}` while
  `MessageCore` stays at 1. That last part is the load-bearing one —
  `MessageCore.version` sits **inside the hashed core**, so bumping it re-hashes
  every message in existence; per-type versioning is what stops an unrelated
  addition dragging content-addressing with it. A decoder judges bytes against
  *the decoded type's* accepted set.

---

## 11. Decisions (resolved)

| Decision | Choice | Why |
|---|---|---|
| Recovery anchor | **None** | Social recovery only; an anchor adds complexity and fights the philosophy. |
| Client scope | **Native app first** (Tauri v2: Android + Linux desktop; revised 2026-07-11, was "PWA only"), **plus a browser shell over the same client** (2026-11-28, ADR 0005) | The browser platform carried the MVP's hardest costs (Web Push, evictable IndexedDB keystore, TLS/VAPID ops) and denies true p2p; native reuses the proven Rust client stack and hole-punches. The browser client exists to make zink easy to try: the same code as WASM, relay-only, usable while open, with an evictable identity — and it says so. |
| Wire format | **BORSH** | Deterministic encoding required for content-addressing. |
| Pairwise channel | **Static sealed-box** | Simple; FS has low value for a history-retaining friends app. |
| Device history sync | **Peer sync + content-key re-wrap** | No shared family key; device sync = peer sync. |
| Relays | **Anyone can run one; interchangeable** | Minimal, replaceable infrastructure. |
| Ordering | **Lamport (`logical`) + per-sender `seq` + DAG** | Partial-view ordering, gap detection, honest concurrency. |
| Message integrity | **Commit the content-key in the core** (`key-commit`) | AEADs aren't key-committing; without it "same id ⇒ same content" breaks. |
| ContactRecord wire form | **Relay endpoints as dial strings** (`id@ip:port`); QR payload = `ZINK:<base32(borsh)>` | Compact, human-inspectable, QR-alphanumeric-mode friendly; richer relay addressing (browser relay URLs) is a version bump. |
| Relay-coordinated connectivity | **One binary, both roles**: the mailbox ALPN *and* an embedded iroh relay server (plain HTTP — no domain, no cert). A device **homes** to its own relays (`RelayMode::Custom`, still multi-relay); a peer holding its record dials it **by key** through them — rendezvous → holepunch → encrypted-QUIC relaying as fallback. `RelayEntry { mailbox, relay_url }` pairs the two addresses in one structured entry | Cross-NAT reachability with **no discovery service and no third party**: the record already names the service holding your mailbox, so it names the one that finds you. One entry, because parallel lists of the same service's addresses would drift ([sync-primitives.md](./design/sync-primitives.md) §4, D0b, resolved 2026-07-18) |
| QAD port (interop) | **Same-port convention:** the relay serves QUIC address discovery on **UDP at the relay URL's own port number**; a URL with no explicit port implies iroh's default **7842**. The cert is self-signed, unpinned, and clients skip verification | A second implementation must derive the QAD port from the URL alone, and one number per relay keeps several relays on one host collision-free. Nothing security-relevant rides on that TLS: iroh authenticates by endpoint key, so a QAD man-in-the-middle can at most misreport an observed address (degraded holepunching) — putting a webpki CA in the trust path would be the bigger concession (De2, resolved 2026-07-19) |
| AEAD + commitment | **XChaCha20-Poly1305** (fresh random nonce, `nonce ‖ ct`); commitment = BLAKE3 `derive_key("zink v1 key-commit", content-key)` | Random-nonce-safe AEAD; domain-separated commitment, not a bare hash. |
| Key sealing | **libsodium-style sealed box** (X25519 via the standard Ed25519 conversions) | Anonymous, per-recipient, vetted construction — nothing hand-rolled. |
| `seq` origin | **0-based per (sender, conversation)** | Sender's first message = 0 (genesis included); a cross-impl interop point. |
| `who-is-this` format & hops | **`WhoIs{key}` on the peer sync ALPN → the responder's stored ContactRecord (self-claims verbatim) or `NotHeld`; default policy contacts-only; hop limit 1, structurally** (learned answers are never re-served; no forwarding — a later version bump may add it) | One primitive doubles as identity discovery *and* record freshness (§3.6); social graph as the trust boundary; declining ≡ not-knowing on the wire ([who-is-this.md](../docs/design/who-is-this.md), resolved 2026-07-19). |
| Re-wrap op | **`GetKeys{ids}` on the peer sync ALPN → `Wraps{(id, KeyWrap)}` re-sealed to the caller's connection key; batch-capped both sides (`MAX_GET_KEYS_IDS`); served to recognized own devices only — anyone else gets `NotHeld`** | One bounded op is the whole "new device reads old history" story (§5.2 — cheap, no body re-encryption, ids never move); "willingness to re-wrap" stays at its narrowest until the recovery flows (D4+) need more ([multi-device.md](../docs/design/multi-device.md) §6, resolved 2026-07-19). |
| Endorsements | **The `WhoIs` answer carries the responder's own signed claims about the subject (`Known{record, endorsements}`); an endorsement counts only when its `attester` IS the answering connection key** | §3.5's "return their attestations about that key", cashed in; relaying others' claims would be second-hand gossip, so the attester-is-responder rule keeps hop limit 1 structural for the whole trust layer ([web-of-trust.md](../docs/design/web-of-trust.md) §3, resolved 2026-07-21). |
| Presence | **Volunteered: `Here{ttl_secs}` on the peer sync ALPN → `Noted`, the same answer to anyone. Believed for the TTL on the receiver's own clock (`0` = gone); the claimant is the connection key. Peer connections only — never deposited in a mailbox, never stored** (2026-12-15) | "Reachable" is not "here" on a device that is dialable around the clock, so only the owner can state it — to keys they chose (tenet 3). Asking a relay instead would be a pollable timeline and an unverifiable answer. `docs/design/presence.md`. |
| `Negative` evaluation | **Read-time only, per the §3.2 voiding rule; a repudiation is published in the issuer's record and served as an endorsement. Addressing exclusion is per-observer policy — MVP: only a disavowal from the observer's own keys or from *the same person* (shared contact entry, or any held `same-person-as` between attester and key — the same-person scoping ignores voiding: a voided link no longer clusters but still scopes whose word counts); third-party negatives warn, never exclude** | §3.3's "a repudiated key drops out of the set" made precise; nothing is enforced, deleted, or arbitrated — mutual disavowals surface, and explicit sends to a disavowed entry still work (the manual override) ([web-of-trust.md](../docs/design/web-of-trust.md) §4, resolved 2026-07-21). |

| Person vs device names | **Two self-claim kinds: `name` names the person ("Mårten"), `device-label` the device ("phone", "laptop") — each issued per device, superseding independently (revision is already scoped per claim kind). Variant appended in-place at v1 (pre-deployment norm)** | One self-claimed string carried two meanings ("mårten laptop"); split, clients render "Mårten · laptop", prefill person and device separately, and cluster by agreeing person names — while profiles stay per-device: person-name drift across one person's devices is legitimate and resolves by revision + agreement ([7-profile-pages](../docs/projects/7-profile-pages/tracker.md) S1, resolved 2026-08-20). |
| Wake URL | **`Register { wake: Option<WakeUrl> }` (`MailboxRequest` v2) → `Registered { wake_accepted }` (`MailboxResponse` v2). `WakeUrl` is an opaque non-empty string of at most 4096 bytes; each `Register` replaces the stored one and `None` clears it. The relay POSTs it, empty, for a deposit left undrained; which URLs it will contact is operator policy** | Waking a sleeping device needs the platform's push service, which needs credentials tied to an app build — so they cannot live in an interchangeable relay. A URL keeps the relay generic and secret-free and the protocol ignorant of any push vendor; an empty POST keeps content out of the push by construction; `wake_accepted` keeps the relay honest about a wake it will not send ([14-push-notifications](../docs/projects/14-push-notifications/tracker.md) S1, resolved 2026-11-28). |
| Record relays bind to the publishing device | **A record's `relays` are the rendezvous of the device that published it — its own key, listed first; further listed keys are advisory identity evidence, never addressing. Relays for a key resolve only through that key's own records (read-time provenance classes unchanged); a key with no routable record is unroutable — the existing unroutable-members rule applies** | One relay set must never smear across a key set: a person's devices need not share relays, and depositing for a sibling at the publisher's mailboxes stores what nobody drains while faking the delivery cue. Clients resolve relays per key and deposit for a key only at relays its own records name ([7-profile-pages](../docs/projects/7-profile-pages/tracker.md) S1–S2, resolved 2026-08-20). |

**Still to pin down (implementation-level):** sync-time head/`seq` exchange, relay
discovery/config UX, and the
deferred capability/token gating mechanism (added as a versioned field when needed).
*(The mailbox auth/handshake is resolved and shipped — connection-key auth over the
`zink-mailbox/1` ALPN, [mailbox-wire-protocol.md](../docs/design/mailbox-wire-protocol.md).
Push-service specifics (FCM, Web Push) belong to the push gateway and the clients, not the
protocol: §5.3.)*

---

## 12. Suggested phasing

| Phase | Deliverable | Proves |
|---|---|---|
| **0** | Keys, one device, 1:1 fan-out messages, images, mailbox + push | The hard delivery/offline plumbing |
| **1** | Attestations + local name resolution + multi-device (peer-sync + content-key re-wrap) | Fluid identity & "this key is also me" |
| **2** | Multi-recipient fan-out + the message DAG (parents, heads, `logical`/`seq`, linearization) | Group chat with no group crypto |
| **3** | Profile attestations + "who is this?" discovery, concurrency-aware views | The social identity layer |

---

## References

- [Iroh 1.0 — Dial Keys, not IPs](https://www.iroh.computer/blog/v1)
- [iroh WebAssembly & browser support](https://docs.iroh.computer/deployment/wasm-browser-support)
- [Iroh & the Web](https://www.iroh.computer/blog/iroh-and-the-web)
- iroh-blobs — content-addressed blob transfer on top of iroh
- iroh-gossip — optional/future; not used in the core protocol
