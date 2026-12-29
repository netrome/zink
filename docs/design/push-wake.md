# Design: Push wake (waking a sleeping phone)

A phone whose app is not running still shows a notification when a message
arrives. Downstream of [mailbox-wire-protocol.md](./mailbox-wire-protocol.md)
(the wake URL in `Register`) and [live-delivery.md](./live-delivery.md) (the
nudge a wake backs up).

Status: **built (project 14); the long-idle and overnight runs are still
owed.** ⚠️ marks what is unmeasured or undecided.

## 1. Goal & non-goals

**Goal.** A message deposited for a phone whose process Android has frozen
or killed produces the same local notification, with petname and preview,
that it produces while the app runs.

**Non-goals.** Content in a push. A push service in the protocol. Waking a
desktop or a browser (a browser leg is a follow-up on the same gateway).

## 2. The path

```
sender ─ deposit ─▶ relay ─ POST, no body ─▶ push gateway ─▶ FCM ─▶ phone
                    holds the wake URL       holds the         drains, decrypts,
                    no secrets               Firebase key      notifies locally
```

- **The device registers a wake URL** with each of its relays. To the
  protocol it is an opaque bounded string; to the relay, a URL to POST.
- **The relay POSTs it, empty,** when a deposit sits undrained (§3).
- **The gateway (`zink-push`) forwards to FCM.** The FCM token rides in the
  URL path (`/fcm/<token>`), so the gateway keeps no table and clients never
  talk to it.
- **The phone drains and notifies** (§5). Whether a message notifies, and
  with what text, is decided there after decrypt.

**Why a URL and not "the relay sends pushes".** Waking a phone needs the
platform's push service, and its credentials are tied to an app build: an
FCM token works only with the Firebase project the APK was built against.
Relays are interchangeable and untrusted, so they cannot hold such a key. A
URL keeps the relay generic and secret-free, keeps every push vendor out of
the protocol, and lets a different wake mechanism (UnifiedPush, Web Push
through a gateway route) be a client-side choice of URL.

**Why the gateway is one central service.** Everyone running the published
APK shares the gateway that holds its Firebase key, the way people share a
relay. That is a centralised role the system did not have before; what it
is trusted with is in §6.

## 3. When a relay wakes

A deposit that newly lands in a mailbox with a wake URL schedules a wake:

- no live connection for that key: wake at once;
- a live connection: nudge as before, and wake only if the envelope is
  still unacked after a short grace period (5 s). A socket frozen by Doze
  looks alive to the relay, so "connected" is not proof of delivery;
- one pending wake per mailbox; a duplicate deposit schedules none;
- best-effort, no retry. A lost wake costs nothing the fetch-on-open
  backstop does not cover.

`410 Gone` from the gateway (FCM reports the token dead) makes the relay
forget the URL. Which URLs a relay will contact is operator policy
(`WakePolicy`): by default `https` to public addresses only, with no
redirects, because the URL is chosen by a stranger.

## 4. The gateway

`POST /fcm/<token>` with no body; a body is refused, so content cannot
transit even from a buggy relay. It answers `204` sent, `410` dead token,
`429` over 30 wakes per token per minute, `502` when FCM refuses the
gateway itself, `503` when FCM is unreachable.

`410` is sent only on FCM's own `UNREGISTERED` code, never on a bare `404`:
a wrong project id is also a `404`, and calling that a dead token would
make every relay forget every wake URL.

The message is data-only, high priority, with one collapse key: the app is
started to handle it, nothing is shown that the app did not decide to show,
and a phone that was offline gets one wake, not one per missed message.

## 5. The phone

**One command layer per process.** Two things start the app's process: the
user opening it, and a push with no Activity. Both use the same `Commands`
(`process()` in `app/src-tauri`), so there is one client and one store
handle whichever comes first, and the second finds the client open. The
edge works without the Tauri app: with no app to show a notification, it is
kept and handed to Kotlin.

**A wake has two halves.** `Commands::wake` drains every home relay once
and composes the notifications; Kotlin posts them; then `Commands::settle`
heals what arrived (missing history, unknown members, stale records) and
retries the outbox. Healing dials peers and can wait out a 10 s connect
deadline each time, and Android gives a high-priority push about 20 s. A
wake that healed first and ran out of time would have stored the messages
and shown none. The drain is bounded at 10 s and the whole wake at 18 s.

A wake starts no live-delivery loops: a loop's own drain would notify
after the wake had already answered.

**No foreground service.** The app used to hold its process alive with a
foreground service, a permanent notification and a battery-exemption
prompt (live-delivery.md §5), and Android killed it anyway. The wake
replaces all three. The costs: a phone without Google Play services gets
its mail when the app is next opened, and a backgrounded phone is no longer
dialable, so direct delivery and peer sync to it fall back to the mailbox.

**When the drain fails,** the phone posts a content-free "New messages".
The relay asked for the wake because mail is waiting, and that is all that
is known. ⚠️ It can be wrong in one case: the waiting mail is from the
user's own device (§7).

**The wake URL reaches the client before its first register.** Every
`Register` replaces the stored URL and one without it clears it, so a
process must know the URL before it registers anywhere. Kotlin builds the
URL from the gateway address and the FCM token, keeps it in a file in the
app data directory, and tells the running client when it changes; a process
started by a push reads the file. The client holds the URL in memory
(`Client::set_wake_url`) because a token can change under a running app.

**Configuration is one resource file,** `res/values/firebase.xml`: four
Firebase identifiers and the gateway address. Firebase initialises itself
from the identifiers, which stand in for `google-services.json` and its
Gradle plugin. They are public; every APK carries them. A fork replaces
all five and runs its own gateway.

Every wake's outcome and timings are recorded on the device
(`Diag.kt`) and listed on the app's Diagnostics page. A wake posts no
notification about itself.

**One poster, one tap.** `Notifications.kt` posts for the wake and for the
running app, so both look alike and carry the conversation's id. The tapped
id waits in the shell until the UI takes it (`take_tapped_chat`), because the
tap may be what starts the app. The browser does the same with its service
worker: a message to the open page, or a `#CHAT:` fragment for a new one.

Measured (one phone, debug build, unplugged): a cold wake after a reboot
took 0.6 s from push to process, and an empty drain 0.2 s. ⚠️ Not yet
measured: an hour or more of Doze, mobile data, a release build.

## 6. What each party learns

| Party | Holds | Learns |
|---|---|---|
| Relay | A wake URL per mailbox | The gateway a device uses and its push token, a stable handle for that install. It already knew sender, recipients and timing. |
| Gateway | The Firebase sending key | That a token was woken, when, and from which relay address. No zink keys, no content. |
| Google | The token ↔ handset binding | That this install was woken, and when. |

The wake URL is a bearer capability: whoever knows it can wake the device.
Only the device's own relays are given it.

## 7. Open

- ⚠️ **Own-device wakes.** Send-to-self deposits every message to the
  user's other devices, and a relay cannot tell a sibling from a contact,
  so a message typed on the laptop wakes the phone, which drains and stays
  silent. Google may deprioritise high-priority pushes that show nothing.
  The escape hatch, telling the relay which sender keys not to wake for,
  would tell it which keys are siblings.
- ⚠️ **No Android JNI context is given to iroh,** with or without the wake.
  iroh then uses public DNS servers in place of the system's, and documents
  that a `panic = "abort"` build aborts on the first lookup; release builds
  evidently run, so this is unexplained.
