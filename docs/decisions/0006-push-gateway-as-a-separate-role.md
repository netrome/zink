# 0006 · A push gateway is its own role: central, stateless, outside the protocol

- **Status:** Accepted
- **Date:** 2026-12-26
- **Tenets:** 5 (relays are untrusted infrastructure), 9 (p2p when possible, relayed when necessary), 4 (the protocol provides building blocks)
- **Where it landed:** project 14-push-notifications · S1–S6 (design:
  [push-wake.md](../design/push-wake.md); wire: SPEC §5.3 and §11)

## Context

A phone that is asleep cannot be reached by a peer or by a relay. The first
answer was to keep the app's process alive with a foreground service; Android
killed it anyway, and delivery stalled until the app was opened. The platform's
own answer is its push service, and that brings a constraint the rest of zink
does not have: **the credential that sends a push is tied to an app build.** An
FCM token works only with the Firebase project the APK was built against.

So someone must hold that project's sending key, and every wake for that build
must pass through them and through Google. Three places could hold it:

- **Relays.** They already see the deposit. But relays are interchangeable and
  untrusted, and anyone may run one; a key that every relay needs is a key
  everyone has.
- **Senders.** No party in between, but then every contact could wake the
  phone at will, and holds a stable handle for it.
- **One separate service** per app build.

## Decision

Waking a device is done by **a push gateway, a role distinct from relays**:

- **The protocol knows only a wake URL.** A device registers an opaque URL
  with each of its relays; a relay POSTs it, with no body, when mail sits
  undrained. Nothing in the protocol or the relay names a push vendor, and a
  wake carries no content, sender or count.
- **The gateway (`zink-push`) holds the push credential and nothing else.** It
  is stateless: the push token rides in the URL path, so there are no
  accounts, no key ↔ token table, and no state a user depends on. It refuses
  request bodies. Clients never talk to it.
- **It is central on purpose, per app build.** Everyone running one published
  build shares the gateway that holds its key. A fork with its own Firebase
  project runs its own.
- **Notification stays on the device.** The wake only starts the client, which
  drains, decrypts, and decides what to show.

## Consequences

- **A new party to trust, narrowly.** The gateway learns that a token was
  woken, when, and from which relay address; Google learns that an install was
  woken. Neither sees keys, senders or content. A relay additionally learns
  its users' wake URLs, a stable handle per install.
- **A single point of failure for wakes, not for delivery.** If the gateway or
  Google is down, mail still waits in the mailbox and arrives when the app is
  opened. Nothing is lost; it is late.
- **A dependency on Google for the Android build.** A phone without Google
  Play services is not woken. The foreground service that covered that case
  is retired.
- **The wake URL is a bearer capability.** Whoever holds it can wake the
  device, so it goes only to the device's own relays, and a relay decides by
  operator policy which URLs it will contact.
- **Escape hatches, none of them a protocol change:** a UnifiedPush
  distributor's endpoint is already a URL to POST to, so it can be registered
  with no gateway and no Google; a browser client would use a Web Push route
  on the same gateway; a self-built APK uses its builder's gateway.
- **Revisit if** the gateway acquires state users depend on, starts to see
  anything but tokens, or becomes something clients must talk to. Each would
  make it a registry, which this decision rules out.

## Ties to the philosophy

Tenet 5 says relays are untrusted and replaceable, which is exactly why they
cannot hold a credential bound to one app build: the role had to be split out
or the tenet given up. Tenet 9 accepts infrastructure where p2p cannot reach,
and a sleeping phone is the plainest such case; the gateway is the smallest
piece of it that works, kept to a single stateless hop that carries nothing.
Tenet 4 is why the protocol got a URL and not a push API: a URL is a building
block, and which service answers it is the client's choice.
