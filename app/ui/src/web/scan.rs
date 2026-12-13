//! Camera QR scanning in a browser (project 11 S7). The native shell has a
//! Tauri plugin for this; the UI asks for it by the plugin's command names
//! (`plugin:barcode-scanner|scan` and friends), and here the web shell
//! answers the same names — so the scan screens cannot tell the difference.
//!
//! The camera is `getUserMedia`, shown in a `<video>` laid over the page
//! (which the UI has already emptied but for its cancel overlay). Frames
//! go through a canvas to a bundled decoder: browsers' own
//! `BarcodeDetector` is missing on the phones this is for.

use std::cell::Cell;

use js_sys::{Object, Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    CanvasRenderingContext2d, HtmlCanvasElement, HtmlVideoElement, MediaStream,
    MediaStreamConstraints, MediaStreamTrack,
};

/// What the plugin rejects a cancelled scan with; the UI swallows exactly
/// this (`scan_failed`).
const CANCELLED: &str = "cancelled";

/// Every refusal ends the same way: the paste box still works.
const PASTE_INSTEAD: &str = "paste the code instead";

/// Time between decode attempts. Decoding a frame takes a few tens of
/// milliseconds; this leaves the page responsive in between.
const FRAME_INTERVAL_MS: i32 = 150;

/// Frames are scaled down so their long side is at most this. A dense
/// contact code still has several pixels per module at this size, and the
/// decoder's cost grows with the pixel count.
const MAX_FRAME_SIDE: u32 = 1280;

/// Over the page, under the UI's cancel overlay (z-index 20).
const VIDEO_STYLE: &str =
    "position:fixed;inset:0;width:100%;height:100%;object-fit:cover;background:#000;z-index:10";

thread_local! {
    /// Set by `cancel`, read by the scan in flight (one at a time: the UI
    /// shows nothing else while scanning).
    static CANCEL_REQUESTED: Cell<bool> = const { Cell::new(false) };
}

/// Answer one of the scanner plugin's commands (`operation` is what
/// follows `plugin:barcode-scanner|`), with the plugin's result shapes.
pub async fn answer(operation: &str) -> Result<serde_json::Value, String> {
    match operation {
        // The browser asks on its own, when the camera is opened.
        "request_permissions" => Ok(serde_json::Value::Null),
        "scan" => scan()
            .await
            .map(|content| serde_json::json!({ "content": content })),
        "cancel" => {
            CANCEL_REQUESTED.set(true);
            Ok(serde_json::Value::Null)
        }
        other => Err(format!("unknown scanner command `{other}`")),
    }
}

/// Show the camera until it sees a QR code, and return what the code says.
async fn scan() -> Result<String, String> {
    CANCEL_REQUESTED.set(false);
    let camera = Camera::open().await?;
    loop {
        pause(FRAME_INTERVAL_MS).await;
        if CANCEL_REQUESTED.get() {
            return Err(CANCELLED.into());
        }
        if let Some(content) = camera.frame().and_then(|frame| frame.decode()) {
            return Ok(content);
        }
    }
}

/// An open camera with its preview on the page. Dropping it turns the
/// camera off and takes the preview away, however the scan ended.
struct Camera {
    stream: MediaStream,
    video: HtmlVideoElement,
    canvas: HtmlCanvasElement,
    context: CanvasRenderingContext2d,
}

impl Camera {
    async fn open() -> Result<Self, String> {
        let unavailable = || format!("the camera is not available here — {PASTE_INSTEAD}");
        let window = web_sys::window().ok_or_else(unavailable)?;
        let document = window.document().ok_or_else(unavailable)?;
        // Absent on a page that is not served over HTTPS.
        let devices = window
            .navigator()
            .media_devices()
            .ok()
            .filter(|devices| !devices.is_undefined())
            .ok_or_else(|| format!("the camera needs an https page — {PASTE_INSTEAD}"))?;

        // The back camera where there is one; any camera otherwise.
        let video_wanted = Object::new();
        let _ = Reflect::set(&video_wanted, &"facingMode".into(), &"environment".into());
        let constraints = MediaStreamConstraints::new();
        constraints.set_video(&video_wanted);
        let stream: MediaStream = JsFuture::from(
            devices
                .get_user_media_with_constraints(&constraints)
                .map_err(|e| refusal(&e))?,
        )
        .await
        .map_err(|e| refusal(&e))?
        .unchecked_into();

        let element = |tag: &str| document.create_element(tag).map_err(|_| unavailable());
        let video: HtmlVideoElement = element("video")?.unchecked_into();
        let canvas: HtmlCanvasElement = element("canvas")?.unchecked_into();
        // Frames are read back every tick; say so, or the browser keeps
        // the canvas on the GPU and each read is a slow copy.
        let reads = Object::new();
        let _ = Reflect::set(&reads, &"willReadFrequently".into(), &JsValue::TRUE);
        let context: CanvasRenderingContext2d = canvas
            .get_context_with_context_options("2d", &reads)
            .ok()
            .flatten()
            .ok_or_else(unavailable)?
            .unchecked_into();
        // From here the camera is on: `camera` turns it off when dropped.
        let camera = Self {
            stream,
            video,
            canvas,
            context,
        };

        // iOS plays a video fullscreen in its own player unless told the
        // video belongs inline, and refuses to start one that is not muted.
        let _ = camera.video.set_attribute("playsinline", "");
        let _ = camera.video.set_attribute("style", VIDEO_STYLE);
        camera.video.set_muted(true);
        camera.video.set_autoplay(true);
        camera.video.set_src_object(Some(&camera.stream));
        document
            .body()
            .ok_or_else(unavailable)?
            .append_child(&camera.video)
            .map_err(|_| unavailable())?;
        if let Ok(playing) = camera.video.play() {
            // A refusal here leaves `autoplay` to start it.
            let _ = JsFuture::from(playing).await;
        }
        Ok(camera)
    }

    /// The camera's current picture; `None` until it has delivered one.
    fn frame(&self) -> Option<Frame> {
        let (width, height) = scaled_to_fit(
            self.video.video_width(),
            self.video.video_height(),
            MAX_FRAME_SIDE,
        )?;
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        let (w, h) = (f64::from(width), f64::from(height));
        self.context
            .draw_image_with_html_video_element_and_dw_and_dh(&self.video, 0.0, 0.0, w, h)
            .ok()?;
        let pixels = self.context.get_image_data(0.0, 0.0, w, h).ok()?.data();
        Frame::from_rgba(
            &pixels,
            usize::try_from(width).ok()?,
            usize::try_from(height).ok()?,
        )
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        for track in self.stream.get_tracks() {
            track.unchecked_into::<MediaStreamTrack>().stop();
        }
        self.video.set_src_object(None);
        self.video.remove();
    }
}

/// `width × height` shrunk, keeping its shape, until neither side exceeds
/// `max_side`. `None` for an empty picture.
fn scaled_to_fit(width: u32, height: u32, max_side: u32) -> Option<(u32, u32)> {
    let long = width.max(height);
    if width == 0 || height == 0 {
        return None;
    }
    if long <= max_side {
        return Some((width, height));
    }
    let shrink = |side: u32| {
        let scaled = u64::from(side) * u64::from(max_side) / u64::from(long);
        u32::try_from(scaled).unwrap_or(max_side).max(1)
    };
    Some((shrink(width), shrink(height)))
}

/// One greyscale picture: `width * height` brightness values, row by row.
struct Frame {
    luma: Vec<u8>,
    width: usize,
    height: usize,
}

impl Frame {
    /// From canvas pixels (four bytes each: red, green, blue, alpha).
    /// `None` unless `rgba` holds exactly `width * height` pixels.
    fn from_rgba(rgba: &[u8], width: usize, height: usize) -> Option<Self> {
        let expected = width.checked_mul(height)?.checked_mul(4)?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return None;
        }
        let luma = rgba
            .chunks_exact(4)
            .map(|pixel| {
                // Rec. 601 weights, scaled to sum to 256.
                let weighted =
                    u32::from(pixel[0]) * 77 + u32::from(pixel[1]) * 150 + u32::from(pixel[2]) * 29;
                u8::try_from(weighted >> 8).unwrap_or(u8::MAX)
            })
            .collect();
        Some(Self {
            luma,
            width,
            height,
        })
    }

    /// The text of a QR code in the picture, if one can be read.
    fn decode(&self) -> Option<String> {
        let mut image =
            rqrr::PreparedImage::prepare_from_greyscale(self.width, self.height, |x, y| {
                self.luma[y * self.width + x]
            });
        image
            .detect_grids()
            .into_iter()
            .find_map(|grid| grid.decode().ok())
            .map(|(_, content)| content)
    }
}

/// Why the browser would not hand over a camera, in the user's terms.
fn refusal(error: &JsValue) -> String {
    let name = Reflect::get(error, &"name".into())
        .ok()
        .and_then(|name| name.as_string())
        .unwrap_or_default();
    let why = match name.as_str() {
        "NotAllowedError" | "SecurityError" => "camera access was refused",
        "NotFoundError" | "OverconstrainedError" => "this device has no camera to use",
        "NotReadableError" => "the camera is in use by something else",
        _ => "the camera could not be opened",
    };
    format!("{why} — {PASTE_INSTEAD}")
}

/// Let the page breathe for `ms` milliseconds.
async fn pause(ms: i32) {
    let waited = Promise::new(&mut |resolve, _reject| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = JsFuture::from(waited).await;
}

#[cfg(test)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::*;

    // In a browser, like the code under test: `cargo test --target
    // wasm32-unknown-unknown --features web` (web/smoke/run.sh runs it).
    wasm_bindgen_test_configure!(run_in_browser);

    /// A contact record of realistic size: two keys' worth of hex and a
    /// relay with its URL, about what `ZINK:` codes carry.
    const RECORD: &str = "ZINK:1:5624d601c59cd7fc6a7e78b8e4279930e57c53928f2b785b0cf53c854f7637a6:\
        alice:phone:5624d601c59cd7fc6a7e78b8e4279930e57c53928f2b785b0cf53c854f7637a6\
        @65.109.124.100:4400#https://zink.blankfors.se:\
        c0ffee01c59cd7fc6a7e78b8e4279930e57c53928f2b785b0cf53c854f7637a6c0ffee01c59cd7fc\
        6a7e78b8e4279930e57c53928f2b785b0cf53c854f7637a6";

    /// The code for `text` as canvas pixels: `module` pixels per module,
    /// black on white with a quiet zone, or dark grey on light grey when
    /// `washed_out` — a screen photographed in a bright room.
    fn photographed(text: &str, module: usize, washed_out: bool) -> (Vec<u8>, usize, usize) {
        let code = qrcode::QrCode::new(text.as_bytes()).expect("the text fits a QR code");
        let (dark, light) = if washed_out { (90, 170) } else { (0, 255) };
        let quiet = 4;
        let side = (code.width() + 2 * quiet) * module;
        let mut rgba = Vec::with_capacity(side * side * 4);
        for y in 0..side {
            for x in 0..side {
                let (column, row) = (x / module, y / module);
                let inside = (quiet..quiet + code.width()).contains(&column)
                    && (quiet..quiet + code.width()).contains(&row);
                let is_dark = inside && code[(column - quiet, row - quiet)] == qrcode::Color::Dark;
                let value = if is_dark { dark } else { light };
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
        }
        (rgba, side, side)
    }

    #[wasm_bindgen_test]
    fn a_contact_record_is_read_back_from_its_code() {
        // Given
        let (rgba, width, height) = photographed(RECORD, 4, false);
        let frame = Frame::from_rgba(&rgba, width, height).expect("a whole picture");

        // When
        let content = frame.decode();

        // Then
        assert_eq!(content.as_deref(), Some(RECORD));
    }

    #[wasm_bindgen_test]
    fn a_washed_out_code_at_three_pixels_a_module_is_still_read() {
        // Given
        let (rgba, width, height) = photographed(RECORD, 3, true);
        let frame = Frame::from_rgba(&rgba, width, height).expect("a whole picture");

        // When
        let content = frame.decode();

        // Then
        assert_eq!(content.as_deref(), Some(RECORD));
    }

    #[wasm_bindgen_test]
    fn a_picture_without_a_code_reads_as_nothing() {
        // Given
        let rgba = vec![200; 64 * 48 * 4];
        let frame = Frame::from_rgba(&rgba, 64, 48).expect("a whole picture");

        // When
        let content = frame.decode();

        // Then
        assert_eq!(content, None);
    }

    #[wasm_bindgen_test]
    fn pixels_that_do_not_fill_the_picture_are_refused() {
        // Given
        let rgba = vec![0; 10 * 10 * 4 - 1];

        // When
        let frame = Frame::from_rgba(&rgba, 10, 10);

        // Then
        assert!(frame.is_none());
    }

    #[wasm_bindgen_test]
    fn a_large_picture_shrinks_to_the_limit_keeping_its_shape() {
        // Given
        let (width, height) = (1920, 1080);

        // When
        let scaled = scaled_to_fit(width, height, 1280);

        // Then
        assert_eq!(scaled, Some((1280, 720)));
    }

    #[wasm_bindgen_test]
    fn a_small_picture_is_left_alone_and_an_empty_one_is_none() {
        // Given
        let (small, empty) = ((640, 480), (0, 480));

        // When
        let (kept, none) = (
            scaled_to_fit(small.0, small.1, 1280),
            scaled_to_fit(empty.0, empty.1, 1280),
        );

        // Then
        assert_eq!(kept, Some((640, 480)));
        assert_eq!(none, None);
    }
}
