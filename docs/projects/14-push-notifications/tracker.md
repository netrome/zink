# Push notifications: a wake URL, a stateless gateway, FCM

> **Status: ✅ done — closed 2026-12-26** (started 2026-11-28). Closed
> on the strength of cold wakes after a reboot; the long-idle and overnight
> runs were still owed at close (see S5), and the project reopens if they
> fail. Proposed as project 12 and renumbered 14 on 2026-12-26, after
> projects 12 and 13 landed on main first. The design is
> [push-wake.md](../../design/push-wake.md), the decision
> [ADR 0006](../../decisions/0006-push-gateway-as-a-separate-role.md).
> Trigger:
> notifications on the
> Android app are unreliable. The C4c design keeps the process alive with
> a foreground service and a battery exemption, and its recorded limit
> (live-delivery.md §5) is the one that bites: Android kills the process
> anyway, `START_STICKY` revives an empty shell, and delivery stalls until
> the app is opened. This project replaces "stay alive" with "get woken",
> using the platform's push service.

## TL;DR

A device hands each of its relays a **wake URL**. When a deposit for that
device sits undrained, the relay sends an empty HTTPS POST to the URL. For
the Android app the URL points at a small **push gateway**, which forwards
the wake to Google's FCM; FCM wakes the app, which drains its mailboxes
and posts the same local notification it posts today.

```
sender ─ deposit ─▶ Alice's relay ─ POST (no body) ─▶ gateway ─▶ FCM ─▶ Alice's phone
                    holds her wake URL                holds the          drains, decrypts,
                    no secrets                        Firebase key       notifies locally
```

- **The protocol learns one thing:** `register` carries an optional wake
  URL. It is an opaque string to the protocol and a URL to POST to for
  the relay. Nothing in the protocol or the relay knows about FCM.
- **The gateway is stateless.** The FCM token rides in the URL path
  (`https://<gateway>/fcm/<token>`). The gateway holds one secret, the
  Firebase service-account key, and no database. Clients never talk to it.
- **The wake carries nothing.** No body, no sender, no count. Content and
  the decision to notify stay on the device, as today.
- **Centralized on purpose.** Every wake for the published APK passes
  through one gateway and through Google. That is a new role in the
  system and a SPEC change; both are called out below.

## Roles and what each learns

| Party | Holds | Learns |
|---|---|---|
| Relay | A wake URL per registered mailbox | Which gateway a device uses and its push token (a stable handle for that install). It already knew sender, recipients, and timing. |
| Gateway | The Firebase service-account key | That a token was woken, when, and from which relay address. No zink keys, no content. |
| Google (FCM) | The token ↔ handset binding | That this app install was woken, and when. |

**The FCM leg is tied to the APK build.** A token only works with the
Firebase project the app was built against, so only a gateway holding
that project's key can wake that build. Everyone running the published
APK shares one gateway, the way people share a relay. A fork with its own
Firebase project runs its own gateway.

**The wake URL is a bearer capability.** Whoever knows it can wake the
device. In this project only the device's own relays hold it.

## Wake rule (relay)

A deposit that newly lands in a mailbox with a wake URL schedules a wake:

- no live connection for that key: wake now;
- a live connection exists: nudge as today, and wake only if the envelope
  is still unacked after a short grace period (a socket frozen by Doze
  looks alive to the relay, so "connected" is not proof of delivery);
- at most one pending wake per mailbox; a duplicate deposit schedules
  nothing;
- best-effort: no retry queue. A lost wake costs nothing the
  fetch-on-open backstop doesn't cover.

A gateway answer of `410 Gone` (FCM reports the token dead) makes the
relay drop the stored wake URL.

## Representation

- **`WakeUrl`** in `zink-protocol`: a newtype over a UTF-8 string with a
  length cap (proposed 4 KiB; Firebase says not to assume a token size).
  Decoding an over-long value is an error, never a panic. The pure core
  does no URL parsing.
- **Parsed at the relay boundary** into an `https` URL when a `Register`
  arrives; what the relay is willing to POST to is operator policy.
- **`Register { wake: Option<WakeUrl> }`**, `MailboxRequest` version 2.
  Each `Register` replaces the stored value; `None` clears it. The wake
  URL is per device, because a mailbox is. Version 1 is not accepted
  alongside: the two `Register` shapes share a variant index.
- **`Registered { wake_accepted: bool }`**, `MailboxResponse` version 2,
  so a relay that will not POST to that URL says so instead of silently
  never waking (the "never a false acknowledgment" rule).
- **Relay port `Wake`** (one method: POST this URL), with the HTTP adapter
  at the edge and a recording double in tests. `MailboxStore` gains the
  stored wake URL (a file in the mailbox directory).

## Decisions to scope

| Decision | Proposed resolution |
|---|---|
| Who sends to FCM | **A separate `zink-push` binary** (new crate), not the relay. The relay stays app-agnostic and secret-free; OAuth and RSA signing live in the one process that needs them. |
| Gateway interface | `POST /fcm/<token>` with **no body; a non-empty body is rejected**, so content cannot transit even from a buggy relay. `204` on success, `410` for a dead token, `502` when FCM refuses the gateway itself (credentials, project, message shape), `503` when FCM is unreachable or busy, `429` over the limit. Stateless; an in-memory per-token rate limit (30 per minute) is the only abuse control. `410` is sent only on FCM's own `UNREGISTERED` code, never on a bare `404`: a wrong project id is also a `404`, and calling that a dead token would make every relay forget every wake URL. |
| FCM message shape | Data-only, `priority: HIGH`, one fixed `collapse_key`, so a phone that was offline gets one wake rather than a backlog. |
| What the phone does on wake | **Drain, then notify through the existing rules** (petname and preview after local decrypt, own devices silent). A generic "New message" posted straight from the push is rejected as the main path: send-to-self deposits every message to sibling devices, and only the device can tell a sibling from a contact (`notify_arrivals`), so a generic notification would buzz the phone for your own laptop's messages. |
| Running Rust on wake | A JNI entry point in the app's Rust library that opens the client without the Activity or webview, drains every relay once, and returns the notifications for Kotlin to post. If the app's own client is already running in the process, the wake only tells it to drain. One process-wide guard keeps the two from opening the store at once. **This is the risk spike (S3).** |
| When the drain can't finish in the wake window | **Built as proposed (S4): a content-free "New messages".** A rare false positive for own-device sends; the alternative was silence until the app is opened. Confirmed 2026-12-26, for now. |
| Wakes for own-device messages | **Accepted at close, unmeasured** (push-wake.md §7 carries it forward). The relay cannot tell a sibling from a contact, so messages sent from your laptop wake your phone, which drains and stays silent. Google may deprioritise high-priority pushes that do not produce a notification. Lean: accept and measure in the live run. The escape hatch is the device registering sender keys the relay should not wake for, which tells the relay which keys are siblings (mailbox-rendezvous-push.md §9 says it never learns that) and so needs its own decision. |
| Which URLs a relay will POST to | **Resolved in S1 (2026-11-28): operator policy, `WakePolicy`.** Default `public`: `https` only, no redirects, and addresses that are or resolve to loopback, private, link-local, or reserved ranges are refused. `--wake-hosts` narrows that to named gateways, `--wake off` disables wakes, `--wake dev` allows `http` and private addresses for local testing. Allow-list-only was rejected as the default because every relay operator would have to opt in to each gateway. |
| Where the gateway URL comes from | **A build-time constant in the app shell**, since the gateway is bound to the APK's Firebase project. Not a user setting. Desktop registers `None`. |
| Firebase config in the APK | Lean: initialise Firebase from explicit options (project id, app id, API key, sender id) in a small committed config file, without the `google-services` Gradle plugin. These values are public identifiers, not secrets. Confirm in S4. |
| Token from Kotlin to Rust | Kotlin writes the current token to a file in the app's data directory (on start and on `onNewToken`); the app shell reads it when it builds the wake URL for `register`. No plugin bridge. |
| Where the service-account key lives | **Resolved 2026-12-26: on the gateway host, as a secret its config manages.** The key belongs to a service account that can only send FCM messages, not the Firebase project's admin key. On zep it is an agenix secret handed to the service as a systemd credential, readable by no login account. |
| The foreground service | **Retired 2026-12-26 (S6),** with its permanent "zink is connected" notification and the battery-exemption prompt, ahead of the long-idle runs: it was an annoyance and Android killed the process anyway. Phones without Google Play services get their mail when the app is opened. |

## Constraints fixed by canon

- **No content in a push, no plaintext through a relay.** The wake is
  empty at every hop, and the gateway refuses bodies.
- **Relays stay untrusted and interchangeable.** A relay gains one stored
  string and one outbound POST. A relay that refuses to wake says so.
- **No registry.** The gateway keeps no accounts, no key ↔ token table,
  and no state a user depends on.
- **`zink-protocol` stays pure.** `WakeUrl` is a bounded string there;
  HTTP, URL parsing, and policy live in the relay and gateway edges.
- **Notification policy stays client-side.** Whether a message notifies,
  and with what text, is decided on the device after decrypt.
- **Dependencies.** `reqwest`, `hyper`, `ring`, `rustls`, and `jni` are
  already compiled into the tree through iroh and Tauri; the aim is no
  crate that is not already in a lockfile. Each new *direct* dependency
  gets its justification in the slice that adds it. The Android app gains
  `firebase-messaging`, which is the point of the project.

## Slices (draft)

### Phase A: the wake path, no phone needed

- [x] **S1 · Wake URL on the wire and in the relay** (2026-11-28).
  `WakeUrl`, `Register` and `Registered` at version 2, the stored wake
  URL (both store adapters), the `Wake` port with its HTTP adapter
  (`zink-relay/src/http_wake.rs`), the wake rule (`WakeScheduler`,
  `zink-relay/src/wake.rs`) on the relay's `Clock`, and `WakePolicy`.
  `ClientConfig::wake_url` rides every `register`; the CLI takes
  `--wake-url`. The done criterion is the smoke
  `zink-cli/tests/wake.rs`: one CLI registers a loopback wake URL, a
  second deposits for it, and the listener receives one empty POST.
  - The relay's `TestClock` gained the client double's parked-sleep
    control, which the grace-period tests drive.
  - A client that registers with no wake URL clears the stored one. S4
    must have the push token in hand before the app's first `register`,
    or a start without it un-registers the device's wake until the next.
  - A relay's refusal of a wake URL is logged by the client, not yet
    surfaced to the UI; S4 decides whether the app shows it.
  - New direct dependencies in `zink-relay`: `reqwest` and `url`, both
    already compiled in through iroh; and tokio's `net` feature, for the
    resolver that refuses names pointing at private addresses.
- **S2 · `zink-push` gateway.**
  - [x] The gateway (2026-11-28): new crate `crates/zink-push`. Domain
    in `gateway.rs` (path → token, body refusal, rate limit, status
    mapping) over a `Push` port; the FCM adapter in `fcm.rs`
    (service-account JWT signed RS256, access token cached until a
    minute before expiry, the v1 send); the hyper edge in `http.rs`.
    Tested against an in-process stand-in for Google, and by a smoke
    that runs the relay's own wake sender through a served gateway
    (`tests/wake_path.rs`). `deploy/zink-push.service` and DEV-SETUP §7
    cover the Firebase project and the deploy.
  - [x] Live check against real FCM (2026-12-26): a `curl` to the
    gateway deployed on zep (`push.zink.blankfors.se`, the key in agenix)
    with a real token returned `204` and woke the phone.
  - No crate new to the lockfile: every dependency was already compiled
    in through iroh.
  - The FCM token alphabet the gateway accepts (URL-unreserved
    characters and `:`) held for the first real token.
  - The gateway rate-limits per token only. A stranger posting made-up
    tokens costs one FCM request each; a per-source limit belongs in
    the reverse proxy if that is ever abused.

### Phase B: the phone wakes

- **S3 · Spike: Rust on an FCM wake.** A debug build with
  `firebase-messaging`, a `FirebaseMessagingService`, and the JNI entry
  point. Measure on a real phone, screen off and unplugged, with the app
  swiped away: cold start to drained mailbox, against the time Android
  allows a high-priority push (documented at 10 to 20 seconds). Settle
  the store guard between the headless drain and an Activity that starts
  mid-drain.

  Output: the numbers, and corrections to this proposal.
  - [x] The build (2026-12-26). `firebase-messaging`, configured by four
    identifiers in `res/values/firebase.xml` instead of
    `google-services.json` and its Gradle plugin. `WakeService` receives
    the push and calls the JNI entry point (`app/src-tauri/src/wake.rs`),
    which runs the new `Commands::wake`: open the client, drain every
    home relay once, compose the notifications, all inside 15 seconds.
    Kotlin posts what comes back, and for the spike also posts each
    wake's timings on a "Wake diagnostics" channel and prints the token
    to logcat.
  - **Store guard, settled by construction:** the process has one
    command layer (`process()` in the app shell), which the Tauri app and
    the wake both use, so there is one client whichever starts first. Its
    edge works without the app: notifications raised before the app
    exists are handed to Kotlin, or shown by the app if it starts first.
  - A wake starts no live-delivery loops: a loop's own drain would
    notify after the wake had returned its notifications.
  - This build registers no wake URL (S4), so a wake is sent by hand:
    `curl -X POST https://<push-host>/fcm/<token>`.
  - [x] First measurements (2026-12-26), one phone, debug build, wakes
    sent by hand through the deployed gateway. The phone was unplugged
    for the cold wake:

    | Wake | Process age at push | Messages | Drain | FCM transit | Priority |
    |---|---|---|---|---|---|
    | Process alive, no app in it | 5205 ms | 0 | 165 ms | 312 ms | high, kept |
    | Cold, after a reboot | 600 ms | 3 | 5602 ms | 904 ms | high, kept |

    The cold wake posted its three notifications with name and preview,
    with no Activity or webview. This is also S2's live check: `204`
    from the gateway for a real token.
  - **Correction for S4: notify before healing.** `Client::recv` does not
    return when the mailbox is drained: it then syncs missing history,
    asks who-is, re-wraps, refreshes records and flushes the outbox, each
    of which may dial a peer with a 10 second connect timeout. The wake
    notifies only after all of that, which is the likely reason three
    messages took 5.6 s where an empty drain took 0.2 s. One unreachable
    peer would push a wake past its 15 second budget, and a wake cut off
    there has stored the messages and notified for none. The wake needs
    the drain and the notification first, and the healing after, outside
    the budget.
  - Not yet measured: a phone in Doze (screen off, unplugged, an hour or
    more), mobile data, and a release build. Left to S5, where wakes fire
    on their own.
  - Found on the way: nothing in the app gives iroh an Android JNI
    context, with or without the wake. iroh documents that it then falls
    back to public DNS servers, and that a `panic = "abort"` build (the
    release profile) aborts on the first lookup instead. Release builds
    evidently run, so this is unexplained and worth a check in S4.
- **S4 · FCM wake in the app.** Built 2026-12-26; rationale in
  [push-wake.md](../../design/push-wake.md).
  - [x] The wake URL. Kotlin builds it from the gateway address and the
    FCM token, keeps it in a file, and tells the client when it changes;
    a process started by a push reads the file. `Client::set_wake_url`
    replaces `ClientConfig::wake_url`, since a token changes under a
    running app; `Commands::set_wake_url` registers again at the home
    relays when the URL is new.
  - [x] Notify before healing. `Client::recv` is now `drain` then
    `after_drain`; a wake runs `Commands::wake` (drain and notify, at
    most 10 s), Kotlin posts, then `Commands::settle` heals inside what
    is left of 18 s.
  - [x] Wake notifications use the channel the app's own do, so the user
    has one setting for both.
  - [x] The spike's token-in-logcat is gone; each wake's timings are
    still logged, and shown as a notification in debug builds only.
  - A relay's refusal of the wake URL stays a log line, not UI.
  - [x] On a phone (2026-12-26): after a reboot, with the app never
    opened, messages from a laptop notified on their own. Two cold
    wakes, debug build:

    | Messages | Drain (to notifications) | Total (healing included) | Process age at push | FCM transit |
    |---|---|---|---|---|
    | 1 | 1582 ms | 2132 ms | 334 ms | 6480 ms |
    | 1 | 908 ms | 1939 ms | 645 ms | 1334 ms |

    Notifying before healing brought the drain from 5.6 s (S3) to 1 to
    1.6 s. The first push after a reboot spent 6.5 s in FCM itself.
- **S5 · Live run.** Not run as planned; the project closed without it.
  - [x] A closed app after a reboot notifies on its own, with petname
    and preview (S4's phone check).
  - [ ] Owed at close: a phone idle, unplugged and screen-off for over
    an hour, and overnight.
  - Not tried: a second phone; a release build (everything ran as a
    debug build, and release adds code shrinking and `panic = "abort"`);
    whether Google lowers the push priority for wakes that show nothing,
    which a message from the user's own device produces.
- [x] **S6 · Foreground service retired** (2026-12-26). `DeliveryService`,
  its manifest entry and permissions, and the battery-exemption prompt
  are removed; an upgraded install loses the old "Live delivery"
  notification channel at next launch. A backgrounded phone is no longer
  dialable, so direct delivery and peer sync to it fall back to the
  mailbox and the wake (push-wake.md §5).

## Docs this will touch

- **SPEC §5.3:** wake-on-message becomes "a wake URL registered with the
  relay; the relay POSTs it, content-free, when a deposit sits
  undrained". §8: the push gateway as a component, and the shipped-relay
  paragraph's "does not host a Web Push sender" sentence. §11: a row for
  the wake URL and the gateway role. **This is a protocol change and
  lands with S1, not after.**
- **`docs/design/mailbox-wire-protocol.md`:** `Register` and `Registered`
  at version 2, and the wake rule.
- **`docs/design/mailbox-rendezvous-push.md`:** §6 (Web Push from the
  relay) marked superseded by the wake URL; §9 gains what the relay and
  gateway learn.
- **`docs/design/live-delivery.md` §5:** the foreground service is no
  longer the wake mechanism.
- **New `docs/design/push-wake.md`:** the durable rationale from this
  tracker. Written with S4.
- **ADR 0006:** the push gateway as a role distinct from relays. Written
  at close.
- **DEV-SETUP:** Firebase project setup and the gateway deploy.

## Follow-ups (not this project)

- **Web Push leg for the PWA.** A `/webpush/<endpoint>` route on the same
  gateway, signed with a gateway VAPID key; the relay and wire are
  unchanged. A browser allows one push subscription per install, and the
  gateway being the single sender is what makes that fit a multi-relay
  device. Service-worker decryption is deferred, so the PWA would show a
  generic notification and inherit the own-device false positive.
- **UnifiedPush.** Its endpoints are URLs to POST to, so a distributor's
  endpoint can be registered as the wake URL with no gateway and no
  Google. A client-only addition.
- **Per-peer wake capabilities.** The gateway seals the token with a
  label and expiry into a distinct URL per holder, so a device can hand
  "a key to notify me" to a peer and revoke it. Belongs with
  send-capabilities and deposit gating, which are deferred.
- **iOS.** FCM forwards to APNs, so a native iOS client would reuse the
  gateway's FCM route.
- **Notification deep link** into the conversation (already listed in
  project 6).
