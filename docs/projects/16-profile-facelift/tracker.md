# Profile facelift: one profile page, details one tap down

> **Status: 💡 scoped 2026-12-29, not started.** Trigger: the contact page
> and Me show every capability at one level, so a photo and a relay override
> get equal weight, and each control needs a sentence to explain it.

## Goal

Someone new to zink understands every control on a profile without reading a
paragraph, and nothing an advanced user can do today is lost. Me and every
contact are the same page. UI only: no change to the protocol, the client
core, a command's wire shape, or what is stored.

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
| One edit button | ✎ is in the same place on Me and on a contact, and opens the same sheet: photo and name. On a contact it edits **my lens**, on Me **what I claim**. One line in the sheet says who sees the change. Me's sheet also has the device label. A stranger has no ✎: there is no lens to edit until they are added. |
| Lens tabs | Removed. My lens is the page itself, their claim is the line under the name (per device on its page), and friends' views move to *Shared with friends*. The three layers stay visually separate, as ui-design-system.md §1 requires. |
| Shared with friends | Both directions: what I share about them (name, photo), and what each friend tells me, with the per-friend ask. The line saying the friend will know I asked stays next to the ask. |
| Devices | A list, then a page per device: fingerprint, claims, link evidence, relays and override, split, "this key isn't them anymore". On Me: this device's fingerprint, linked devices, link / unlink / mark compromised. |
| Me settings (⚙) | Online marker and relays, plus the browser notices. A relay shows as its host; the full spec is one tap down. |
| QR | Its own screen, on Me only: the code, copy invite link, copy code. The raw text is not printed. Opening it saves nothing. |
| Saving | Each edit saves where it is made. The "save & show my code" button goes, and a relay is saved when it is added or removed. `set_profile` takes name and relays together, so each sheet sends the stored value for the part it does not edit. |
| What stays on the front | Whatever needs a decision or attention: disavowal warnings, a sibling's conflicting rename, no home relay, a stranger's add / ignore / ask. Moving a warning one tap down would hide it. |
| Icons | A few inline SVGs in one module, no dependency. Every icon-only button has an accessible name. Destructive and unusual acts keep their words. |

## Slices

Each ends with the app runnable and `web/e2e` green. The e2e script finds
controls by their text, so each slice updates the steps it moves.

- [ ] **S1 · Header and edit sheet.** The shared header, ✎ and its sheet,
  the first icons, used by Me and the person page. The rest of both pages
  stays below it, unchanged. *Done when:* a rename and a photo change work
  from the same button on Me and on a contact.
- [ ] **S2 · Contact subpages.** Conversations, Devices and the device page,
  Shared with friends, More. Lens tabs removed. Back goes up one level.
  *Done when:* every act on today's page is reachable, and a contact with a
  disavowed key shows the warning on the front.
- [ ] **S3 · Me: settings, devices, QR.** The ⚙ page, Me's Devices page and
  the QR screen; edits save where they are made. *Done when:* adding a relay
  by typing and by scanning, and linking a device, work from their new homes.
- [ ] **S4 · Copy and polish.** Cut explanatory text that the layout now
  carries, icons for the tab bar and remaining plain actions, and the
  merge dropdown that is unreadable in dark mode. ui-design-system.md §1–§3
  rewritten to match.

## To settle while building

- **The system back button.** Nothing in the app handles Android's or the
  browser's back today. Subpages make that matter more. S2 checks what it
  does now and makes it go up one level if that is small; otherwise it
  becomes a follow-up.

## Non-goals

- Showing a contact's QR.
- The chat screen, beyond the icons in S4.
- Status for my own relays (reachable or not): there is no command for it.
- Any new setting or capability.

## Follow-ups (not this project)

- **Introducing a contact.** Share Bob's code from his profile. A record is
  per device, and its relay list is unsigned, so whoever scans it trusts the
  sharer for the key and the route.
- **Friends of friends.** Who-is answers contacts only (who-is-this.md §4),
  so someone who got Bob's code from Alice cannot refresh it from Bob. Two
  options: Alice signs an introduction that travels with the query, or Bob
  asks his friends who is asking before he answers. The second reveals to
  those friends who contacted him. Needs its own design.
