# Photo crop: pick the face out of any picture

> **Status: ✅ complete (2027-01-01).** Trigger: a profile photo is
> the middle of whatever picture was picked, so a face anywhere else needs
> another app to cut it out first.

## Goal

After picking a photo, drag and zoom it until the circle holds the face. Only
the chosen square is stored and sent: contacts no longer receive the parts of
the picture the circle hides, and the face gets all 256 pixels.

UI only. No change to the protocol, the client, the commands, or what is
stored, and no new dependency.

## Decisions

| Decision | Resolution |
|---|---|
| Representation | A `Crop` is the picture's size, a centre in its pixels, and a zoom from 1 (the largest square that fits) to 8. Every way to make or change one keeps the square inside the picture, so the frame is never partly empty. It is pure, and turns into a `Square` of pixels to draw. |
| One way to draw | The preview and the stored JPEG are the same call on the same bitmap, at two sizes. |
| Controls | Drag to move, a slider to zoom. No pinch: it means tracking two pointers, and the slider works the same with a finger and a mouse. |
| Start | Centred and unzoomed, which is what the circle showed before. |
| Where | A sheet over the screen the photo was picked on, not a screen in the history: the picture is not stored anywhere to come back to. So Android's back leaves the edit screen, sheet and all. A tap beside the sheet does nothing, since a drag may end there. |
| Size | At most 256 pixels a side, as before, and never upscaled. |

## Slices

- [x] **S1 · The edit screen.** 2027-01-01. The crop sheet, for my own photo and for the
  one I choose for a contact. *Done when:* `web/e2e` drags to one side of a
  wide picture and the saved photo is that side, and dragging is smooth on a
  phone with a full-size camera photo.
  *(`app/ui/src/crop.rs`; drawing and encoding in `image.rs`. Run in
  `web/e2e` with touch drags: centred, half way across, zoomed into a corner,
  and cancelled; tried on a phone 2027-01-01. Should a very large photo ever
  stutter, preview from a smaller copy and still crop from the original.)*
- [x] **S2 · Onboarding.** 2027-01-01. The same sheet on first run, behind
  the edit screen's button; `prepare_avatar` is gone. ui-design-system.md
  describes the sheet. *(Run in `web/e2e`.)*

## Non-goals

- Rotation, filters, face detection.
- Cropping pictures sent in a chat.
- Cropping again later: only the cropped square is kept.
