//! The UI's one door to the command layer: `invoke` a command by name with
//! serializable args, get its DTO back. What is behind the door depends on
//! the build — the UI above it cannot tell:
//!
//! - **Tauri** (default): the hand-rolled bridge, ~30 lines of
//!   wasm-bindgen externs instead of a `tauri-sys` dependency (it has
//!   lagged Tauri majors before, and this is all we need).
//!   `withGlobalTauri` puts `invoke` on the window object.
//! - **Web** (feature `web`): the command layer is linked into this very
//!   module and called in-process (`crate::web`).

use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[cfg(not(feature = "web"))]
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn tauri_invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;

    #[cfg(not(feature = "web"))]
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "event"], js_name = listen, catch)]
    async fn tauri_listen(event: &str, handler: &js_sys::Function) -> Result<JsValue, JsValue>;

    /// Global `setInterval` — the backstop poll (live delivery is the
    /// primary path since C4b).
    #[wasm_bindgen(js_name = setInterval)]
    fn js_set_interval(handler: &js_sys::Function, timeout_ms: i32) -> i32;
}

/// Call a command with serializable args, deserialize the response.
/// Command errors (`Err(String)` on the Rust side) come back as `Err` here.
#[cfg(not(feature = "web"))]
pub async fn invoke<R: DeserializeOwned>(cmd: &str, args: &impl Serialize) -> Result<R, String> {
    let args = serde_wasm_bindgen::to_value(args).map_err(|e| e.to_string())?;
    let result = tauri_invoke(cmd, args).await.map_err(display)?;
    serde_wasm_bindgen::from_value(result).map_err(|e| e.to_string())
}

/// Call a command with serializable args, deserialize the response.
/// Command errors (`Err(String)` on the Rust side) come back as `Err` here.
#[cfg(feature = "web")]
pub async fn invoke<R: DeserializeOwned>(cmd: &str, args: &impl Serialize) -> Result<R, String> {
    let args = serde_json::to_value(args).map_err(|e| e.to_string())?;
    let result = crate::web::dispatch(cmd, args).await?;
    serde_json::from_value(result).map_err(|e| e.to_string())
}

/// Run `f` every `ms` milliseconds for the page's lifetime.
pub fn every(ms: i32, f: impl FnMut() + 'static) {
    let closure: Closure<dyn FnMut()> = Closure::new(f);
    js_set_interval(closure.as_ref().unchecked_ref(), ms);
    closure.forget(); // lives as long as the page — intentional leak
}

/// Run `f` on every `event` from the command layer, for the page's
/// lifetime.
#[cfg(not(feature = "web"))]
pub fn on_event(event: &'static str, f: impl FnMut(JsValue) + 'static) {
    let closure: Closure<dyn FnMut(JsValue)> = Closure::new(f);
    let handler: js_sys::Function = closure.as_ref().unchecked_ref::<js_sys::Function>().clone();
    closure.forget(); // lives as long as the page — intentional leak
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(error) = tauri_listen(event, &handler).await {
            web_sys::console::warn_1(&error);
        }
    });
}

/// Run `f` on every `event` from the command layer, for the page's
/// lifetime.
#[cfg(feature = "web")]
pub fn on_event(event: &'static str, f: impl FnMut(JsValue) + 'static) {
    match event {
        "new-messages" => crate::web::on_new_messages(f),
        "presence" => crate::web::on_presence(f),
        "chat-tapped" => crate::web::on_chat_tapped(f),
        unknown => debug_assert!(false, "no such event: {unknown}"),
    }
}

#[cfg(not(feature = "web"))]
fn display(value: JsValue) -> String {
    value.as_string().unwrap_or_else(|| format!("{value:?}"))
}
