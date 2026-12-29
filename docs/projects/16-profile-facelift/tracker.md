# Profile facelift: one profile page, details one tap down

> **Status: 🚧 in progress (scoped 2026-12-29).** Trigger: the contact page
> and Me show every capability at one level, so a photo and a relay override
> get equal weight, and each control needs a sentence to explain it.

## Goal

Someone new to zink understands every control on a profile without reading a
paragraph, and nothing an advanced user can do today is lost. Me and every
contact are the same page. Moving around works as on any phone app: back goes
back, and a tapped notification opens its conversation.

No change to the protocol, the client core or what is stored. S1–S4, S7 and S8
are UI only; S5 adds a command that reads the logs, and S6 passes a
conversation id along with a notification.

## The page

```
 ‹                         ⚙     ⚙ on Me only
          (photo)
          Mårten  ✎
    calls themself "chrome"      only when it differs
       [message]  [QR]           contact: message · Me: QR
  ───────────────────────────
  Conversations             ›    contact only
  Devices (2)               ›
  Shared with friends       ›    contact only
  More                      ›    contact only: merge, delete
```

## Decisions

| Decision | Resolution |
|---|---|
| One page | Me, contacts and strangers share one header component: photo, name, one line under it, actions. Rows below it differ. |
| One edit button | ✎ is in the same place on Me and on a contact, and opens the same screen: photo and name, applied together by **save**. A screen and not an overlay, so back leaves it like any other. On a contact it edits **my lens**, on Me **what I claim**. One line on it says who sees the change. Mine also has the device label. A stranger has no ✎: there is no lens to edit until they are added, which also means no photo of mine for them until then. |
| Lens tabs | Removed. My lens is the page itself, their claim is the line under the name (per device on its page), and friends' views move to *Shared with friends*. The three layers stay visually separate, as ui-design-system.md §1 requires. |
| Shared with friends | Both directions: what I share about them (name, photo), and what each friend tells me, with the per-friend ask. The line saying the friend will know I asked stays next to the ask. |
| Devices | A list, then a page per device: fingerprint, claims, link evidence, relays and override, split, "this key isn't them anymore". On Me: this device's fingerprint, linked devices, link / unlink / mark compromised. |
| Me settings (⚙) | Online marker and relays, plus the browser's notification permission, and in the native app the web app's address for invite links. A relay shows as its host; the full spec is one tap down. |
| QR | Its own screen, on Me only: the code, copy invite link, copy code. The raw text is not printed. Opening it saves nothing. |
| Saving | Each edit saves where it is made. The "save & show my code" button goes, and a relay is saved when it is added or removed. `set_profile` takes name and relays together, so each screen sends the stored value for the part it does not edit. |
| What stays on the front | Whatever needs a decision or attention: disavowal warnings, a sibling's conflicting rename, no home relay, a browser that may evict the key, a stranger's add / ignore / ask. Moving a warning one tap down would hide it. |
| Back | The app writes browser history as it navigates, and the system back button follows it. Tauri's Android shell already sends back to the webview's history; today there is none, so back leaves the app. From a subpage back goes to its parent, from a chat, People or Me to Chats, from Chats out of the app. The on-screen ‹ does the same thing. |
| Under the hood | A *Diagnostics* page, last in ⚙, in every build and for everyone. Nothing in the normal flow points at it or notifies about it. |
| Wake notification | Removed. It appears in debug builds only; the same line is already written to `kotlin-diag.log`, which Diagnostics shows. |
| Icons | A few inline SVGs in one module, no dependency. Every icon-only button has an accessible name. Destructive and unusual acts keep their words. |

## Slices

Each ends with the app runnable and `web/e2e` green. The e2e script finds
controls by their text, so each slice updates the steps it moves.

- [x] **S1 · Back.** 2026-12-29. Navigation writes history; back and ‹ follow it.
  *Done when:* `web/e2e` goes back from a chat and from a contact, and an
  invite link still opens in the running app. Android checked by hand.
  *(`app/ui/src/nav.rs`; run in `web/e2e` and on a phone.)*
- [x] **S2 · Header and edit screen.** 2026-12-29. The shared header, ✎ and its screen,
  the first icons, used by Me and the person page. The rest of both pages
  stays below it, unchanged. *Done when:* a rename and a photo change work
  from the same button on Me and on a contact.
  *(`app/ui/src/profile.rs`, `icons.rs`; run in `web/e2e`, not on a phone.)*
- [x] **S3 · Contact subpages.** 2026-12-29. Conversations, Devices and the device page,
  Shared with friends, More. Lens tabs removed. *Done when:* every act on
  today's page is reachable, and a contact with a disavowed key shows the
  warning on the front.
  *(`app/ui/src/person.rs` is the front, `person/` the pages under it. With
  one device its row goes straight to it, without the list. Sharing is
  ticks, one per thing shared. A stranger's page has "what friends say".
  **message** opens the latest one-to-one chat, or a draft if there is
  none. Run in `web/e2e`, the stranger's page and a friend's answer
  included; merge and split in a one-off run. Not on a phone.)*
- [x] **S4 · Me: settings, devices, QR.** 2026-12-29. The ⚙ page, Me's Devices page and
  the QR screen; edits save where they are made. *Done when:* adding a relay
  by typing and by scanning, and linking a device, work from their new homes.
  *(`app/ui/src/me.rs` is the front, `me/` the pages under it. The camera
  scan is one module now, `scanner.rs`, and leaving a screen ends its scan.
  Run in `web/e2e`, where the camera sees the code a real relay prints; a
  device is linked there by pasted code. The web app
  address, a setting of the native app, is not run by a test. Not on a phone.)*
- [ ] **S5 · Diagnostics.** 2026-12-29: built; **owed: a wake on a phone.** App version, this device's key, relays in full,
  recent wakes, and the tail of the log with a copy button. Removes the wake
  notification and its channel. *Done when:* a wake on the phone posts only
  the message, and its timings are on the page.
  *(`app/ui/src/me/diagnostics.rs`; the native shell reads the files,
  `app/src-tauri/src/diagnostics.rs`. The version includes `git describe`.
  No log call writes message text; contacts' names, keys and addresses are
  in it, and the page says so. Run in `web/e2e`, where there is no log or
  wake to show; reading those is unit-tested.)*
- [x] **S6 · Notification opens its chat.** 2026-12-29. Tapped on a phone; a
  real tap in a browser has not been tried. The conversation id travels with
  the notification through all three places that post one: the push wake
  (Kotlin), the running app (Tauri's plugin) and the browser (service
  worker). Back from there goes to Chats. *Done when:* a tap lands in the
  right chat with the app closed, in the background, and in a browser tab.
  *(On Android `Notifications.kt` posts every notification, the running
  app's too: Tauri's plugin drops a notification's data before the tap. In
  `web/e2e` the service worker's tap handler is run on a real notification,
  since a driver cannot tap one. The wake that could not fetch its mail
  knows no chat, and opens the app.)*
  **Still owed on a phone:** the camera scan and the clipboard (S4), a wake
  (S5).
- [x] **S7 · What a friend says.** 2026-12-29. From a contact's *Shared with friends*,
  see their page as one friend describes them: the name and photo that friend
  shares, marked as the friend's words, with my own name for them beside it. Any friend
  can be picked, one who has not been asked yet included; asking dials only
  them and says so. "Shares nothing" and "not asked yet" read differently.
  Nothing outside that page changes. *Done when:* a friend is asked for the
  first time about a contact added directly, and the page shows their answer.
  *(`app/ui/src/person/friends.rs`. A friend's devices count as one friend.
  That someone had no answer is said when it happens and not kept, so later
  they read as not asked. Not knowing and not saying cannot be told apart,
  and the page says so. Run in `web/e2e`, every answer included.)*
- [ ] **S8 · Copy and polish.** 2026-12-29: built; **owed: the merge dropdown
  on the desktop app**, where it was unreadable (`color-scheme`, set in S3).
  Cut explanatory text that the layout now carries, and icons for the tab bar
  and remaining plain actions. ui-design-system.md §1–§3 and push-wake.md
  match.
  *(What stays says who will know, who sees it, what is lost or what a claim
  does not cover; the rule is in ui-design-system.md §2. Onboarding's copy
  is unchanged. Run in `web/e2e`.)*

## Non-goals

- Showing a contact's QR.
- The chat screen, beyond the icons in S8.
- Status for my own relays (reachable or not): there is no command for it.
- Notification taps on the desktop: Tauri's plugin does not report them.
- Scrolling to the exact message; the tap opens the conversation.
- Sending diagnostics anywhere. The page shows and copies, nothing more.
- Any new setting.

## Follow-ups (not this project)

- **The online marker is slow to return after a restart.** In a browser run,
  a contact's dot came back 63 s after a page reload, against a 30 s ping
  interval. Seen while testing S1, not caused by it, and not looked into.

- **Seeing everyone as a friend does.** Undecided. It would mean asking the
  friend about every contact, which hands them the list, and names that are
  not mine throughout the app invite writing to the wrong person.
- **What message opens** could be a setting: the latest chat, or a new one.
- **Introducing a contact.** Share Bob's code from his profile. A record is
  per device, and its relay list is unsigned, so whoever scans it trusts the
  sharer for the key and the route.
- **Friends of friends.** Who-is answers contacts only (who-is-this.md §4),
  so someone who got Bob's code from Alice cannot refresh it from Bob. Two
  options: Alice signs an introduction that travels with the query, or Bob
  asks his friends who is asking before he answers. The second reveals to
  those friends who contacted him. Needs its own design.
