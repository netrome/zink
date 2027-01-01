//! Choosing which square of a picked picture becomes a profile photo. Only
//! that square is encoded, so the rest of the picture goes nowhere.

use leptos::html::Canvas;
use leptos::prelude::*;
use leptos::task::spawn_local;
use web_sys::{HtmlInputElement, ImageBitmap, PointerEvent};

use crate::image::{self, Square};

/// A picked picture, while its square is being chosen.
pub(crate) type Picked = RwSignal<Option<ImageBitmap>, LocalStorage>;

/// Take the picture a file input was just given.
pub(crate) fn pick(ev: &leptos::ev::Event, picked: Picked, err: impl Fn(String) + 'static) {
    let input = event_target::<HtmlInputElement>(ev);
    let Some(file) = input.files().and_then(|files| files.get(0)) else {
        return;
    };
    // Or picking the same file again, after a cancel, is no change.
    input.set_value("");
    spawn_local(async move {
        match image::decode(&file).await {
            Ok(bitmap) => picked.set(Some(bitmap)),
            Err(e) => err(e),
        }
    });
}

/// The sheet that crops a picked picture, up for as long as there is one.
#[component]
pub(crate) fn CropSheet(
    picked: Picked,
    /// Gets the photo: base64 to send, and a data URL to show.
    done: impl Fn((String, String)) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    move || {
        picked.get().map(|bitmap| {
            view! {
                <Cropper
                    bitmap=bitmap
                    done=move |photo| {
                        done(photo);
                        picked.set(None);
                    }
                    cancel=move || picked.set(None)
                    err=err
                />
            }
        })
    }
}

/// How far in the slider goes: enough for one face in a group.
const MAX_ZOOM: f64 = 8.0;
/// The preview's resolution, whatever size it is shown at.
const PREVIEW_PX: &str = "640";

/// The crop under way: a square of the picture, always inside it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Crop {
    /// The picture's size, in pixels.
    width: f64,
    height: f64,
    /// The square's centre, in the picture's pixels.
    x: f64,
    y: f64,
    /// 1 is the largest square that fits.
    zoom: f64,
}

impl Crop {
    fn centred(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            x: width / 2.0,
            y: height / 2.0,
            zoom: 1.0,
        }
    }

    /// After dragging the picture by this much, in widths of the frame.
    fn dragged(self, right: f64, down: f64) -> Self {
        let side = self.side();
        Self {
            x: self.x - right * side,
            y: self.y - down * side,
            ..self
        }
        .inside()
    }

    /// Zoomed about the centre, with the slider at `position` (0 to 1).
    /// Each step multiplies, so zooming feels even along the slider.
    fn zoomed(self, position: f64) -> Self {
        Self {
            zoom: MAX_ZOOM.powf(position.clamp(0.0, 1.0)),
            ..self
        }
        .inside()
    }

    fn square(&self) -> Square {
        let side = self.side();
        Square {
            left: self.x - side / 2.0,
            top: self.y - side / 2.0,
            side,
        }
    }

    fn side(&self) -> f64 {
        self.width.min(self.height) / self.zoom
    }

    fn inside(self) -> Self {
        let margin = self.side() / 2.0;
        // Not `clamp`, which panics should rounding put the bounds in the
        // wrong order.
        let within = |at: f64, length: f64| at.min(length - margin).max(margin);
        Self {
            x: within(self.x, self.width),
            y: within(self.y, self.height),
            ..self
        }
    }
}

/// The finger or mouse button that is dragging, and where it last was.
#[derive(Clone, Copy)]
struct Drag {
    pointer: i32,
    x: i32,
    y: i32,
}

/// Drag and zoom a picture under a circle, then use what the frame holds.
#[component]
fn Cropper(
    bitmap: ImageBitmap,
    done: impl Fn((String, String)) + Copy + Send + 'static,
    cancel: impl Fn() + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let crop = RwSignal::new(Crop::centred(
        f64::from(bitmap.width()),
        f64::from(bitmap.height()),
    ));
    let bitmap = StoredValue::new_local(bitmap);
    let canvas = NodeRef::<Canvas>::new();
    let drag = StoredValue::new(None::<Drag>);

    Effect::new(move |_| {
        let square = crop.with(Crop::square);
        if let Some(canvas) = canvas.get()
            && let Err(e) = bitmap.with_value(|bitmap| image::draw_square(bitmap, square, &canvas))
        {
            err(e);
        }
    });

    let press = move |ev: PointerEvent| {
        // A second finger does not take over from the first.
        if ev.button() != 0 || drag.get_value().is_some() {
            return;
        }
        // Keeps the drag going outside the frame. Without it, it only ends
        // at the edge.
        if let Some(canvas) = canvas.get_untracked() {
            let _ = canvas.set_pointer_capture(ev.pointer_id());
        }
        drag.set_value(Some(Drag {
            pointer: ev.pointer_id(),
            x: ev.client_x(),
            y: ev.client_y(),
        }));
    };
    let follow = move |ev: PointerEvent| {
        let Some(last) = drag.get_value().filter(|it| it.pointer == ev.pointer_id()) else {
            return;
        };
        let Some(frame) = canvas.get_untracked().map(|canvas| canvas.client_width()) else {
            return;
        };
        let (x, y) = (ev.client_x(), ev.client_y());
        drag.set_value(Some(Drag { x, y, ..last }));
        let frames = |from: i32, to: i32| f64::from(to - from) / f64::from(frame.max(1));
        crop.update(|crop| *crop = crop.dragged(frames(last.x, x), frames(last.y, y)));
    };
    let release = move |ev: PointerEvent| {
        if drag
            .get_value()
            .is_some_and(|it| it.pointer == ev.pointer_id())
        {
            drag.set_value(None);
        }
    };
    let zoom = move |ev| {
        if let Ok(position) = event_target_value(&ev).parse::<f64>() {
            crop.update(|crop| *crop = crop.zoomed(position));
        }
    };
    let accept = move |_| {
        let square = crop.with_untracked(Crop::square);
        match bitmap.with_value(|bitmap| image::encode_avatar(bitmap, square)) {
            Ok(photo) => done(photo),
            Err(e) => err(e),
        }
    };

    view! {
        <div class="sheet-back">
            <div class="sheet" role="dialog" aria-label="crop the photo">
                <div class="crop-frame">
                    <canvas
                        width=PREVIEW_PX
                        height=PREVIEW_PX
                        node_ref=canvas
                        on:pointerdown=press
                        on:pointermove=follow
                        on:pointerup=release
                        on:pointercancel=release
                        on:lostpointercapture=release
                    ></canvas>
                </div>
                <label class="field crop-zoom">
                    "zoom"
                    <input type="range" min="0" max="1" step="0.01" value="0" on:input=zoom />
                </label>
                <div class="crop-actions">
                    <button class="secondary" on:click=move |_| cancel()>
                        "cancel"
                    </button>
                    <button on:click=accept>"use photo"</button>
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::*;

    wasm_bindgen_test_configure!(run_in_browser);

    fn square(left: f64, top: f64, side: f64) -> Square {
        Square { left, top, side }
    }

    #[wasm_bindgen_test]
    fn centred__should_be_the_largest_square_in_the_middle() {
        assert_eq!(
            Crop::centred(900.0, 300.0).square(),
            square(300.0, 0.0, 300.0)
        );
        assert_eq!(
            Crop::centred(300.0, 900.0).square(),
            square(0.0, 300.0, 300.0)
        );
    }

    #[wasm_bindgen_test]
    fn dragged__should_move_the_picture_with_the_finger() {
        // Given
        let crop = Crop::centred(900.0, 300.0);

        // When
        let dragged = crop.dragged(0.5, 0.0);

        // Then
        assert_eq!(dragged.square(), square(150.0, 0.0, 300.0));
    }

    #[wasm_bindgen_test]
    fn dragged__should_stop_at_the_edges() {
        // Given
        let crop = Crop::centred(900.0, 300.0);

        // When
        let top_left = crop.dragged(9.0, 9.0);
        let bottom_right = crop.dragged(-9.0, -9.0);

        // Then
        assert_eq!(top_left.square(), square(0.0, 0.0, 300.0));
        assert_eq!(bottom_right.square(), square(600.0, 0.0, 300.0));
    }

    #[wasm_bindgen_test]
    fn zoomed__should_keep_the_centre() {
        // Given
        let crop = Crop::centred(800.0, 800.0);

        // When
        let zoomed = crop.zoomed(1.0);

        // Then
        assert_eq!(zoomed.square(), square(350.0, 350.0, 100.0));
    }

    #[wasm_bindgen_test]
    fn zoomed__should_stay_inside_when_zooming_out_at_a_corner() {
        // Given
        let corner = Crop::centred(800.0, 800.0).zoomed(1.0).dragged(99.0, 99.0);
        assert_eq!(corner.square(), square(0.0, 0.0, 100.0));

        // When
        let out = corner.zoomed(0.0);

        // Then
        assert_eq!(out.square(), square(0.0, 0.0, 800.0));
    }
}
