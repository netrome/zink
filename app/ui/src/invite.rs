//! Invite links (project 11 S10): a person's code in the fragment of the
//! web app's address, `https://<app>/#ZINK:…`. Opening one starts zink in a
//! browser with that person ready to add. A fragment is never sent to the
//! server the page comes from, so the app's host does not learn who invited
//! whom.
//!
//! The web shell knows its own address. The native app has to be told
//! where a web app lives, and offers no link until it has been.

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["navigator", "clipboard"], js_name = writeText, catch)]
    async fn write_to_clipboard(text: &str) -> Result<JsValue, JsValue>;
}

/// The link that opens the web app at `web_app` with `code` to add.
/// `None` when `web_app` is not a web address.
pub(crate) fn link(web_app: &str, code: &str) -> Option<String> {
    let url = web_sys::Url::new(web_app.trim()).ok()?;
    if !matches!(url.protocol().as_str(), "https:" | "http:") {
        return None;
    }
    url.set_hash(code);
    Some(url.href())
}

/// Where the web app lives: this very page.
#[cfg(feature = "web")]
fn web_app() -> Option<String> {
    let location = window().location();
    Some(format!(
        "{}{}",
        location.origin().ok()?,
        location.pathname().ok()?
    ))
}

/// The `localStorage` key of the web app's address. A setting of this
/// install's UI only: it decides where a link points, nothing else.
#[cfg(not(feature = "web"))]
const WEB_APP_KEY: &str = "zink.web-app";

/// Where the web app lives: wherever the user said, if they have.
#[cfg(not(feature = "web"))]
fn web_app() -> Option<String> {
    window().local_storage().ok()??.get_item(WEB_APP_KEY).ok()?
}

/// Keep (or, given nothing, forget) the web app's address.
#[cfg(not(feature = "web"))]
fn remember_web_app(address: Option<&str>) -> Result<(), String> {
    let storage = window()
        .local_storage()
        .ok()
        .flatten()
        .ok_or("this device cannot keep settings")?;
    match address {
        Some(address) => storage.set_item(WEB_APP_KEY, address),
        None => storage.remove_item(WEB_APP_KEY),
    }
    .map_err(|_| "could not save the address".to_string())
}

/// The web app's address, asked for where it is not known.
#[cfg(not(feature = "web"))]
fn web_app_setting(
    web_app: RwSignal<Option<String>>,
    ok: impl Fn(&str) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let typed = RwSignal::new(web_app.get_untracked().unwrap_or_default());
    let save = move |_| {
        let address = typed.get_untracked().trim().to_string();
        let address = (!address.is_empty()).then_some(address);
        if address
            .as_deref()
            .is_some_and(|address| link(address, "").is_none())
        {
            return err("that's not a web address (https://…)".into());
        }
        match remember_web_app(address.as_deref()) {
            Ok(()) => {
                ok(if address.is_some() {
                    "saved — your invite link is above"
                } else {
                    "removed"
                });
                web_app.set(address);
            }
            Err(e) => err(e),
        }
    };
    view! {
        <div class="dim">
            "an invite link opens zink's web app with your code. \
             where is the web app you'd send friends to? (optional)"
        </div>
        <input
            placeholder="https://…"
            prop:value=move || typed.get()
            on:input=move |ev| typed.set(event_target_value(&ev))
        />
        <button class="secondary" on:click=save>
            "save web app address"
        </button>
    }
}

#[cfg(feature = "web")]
fn web_app_setting(
    _web_app: RwSignal<Option<String>>,
    _ok: impl Fn(&str) + Copy + Send + 'static,
    _err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
}

/// The invite link for `code`, shown in full with a button that copies it.
/// The text stays on screen because a webview may refuse the clipboard.
#[component]
pub(crate) fn InviteLink(
    code: String,
    ok: impl Fn(&str) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let web_app = RwSignal::new(web_app());
    view! {
        {move || {
            let link = web_app.get().and_then(|web_app| link(&web_app, &code))?;
            let copied = link.clone();
            let copy = move |_| {
                let link = copied.clone();
                spawn_local(async move {
                    match write_to_clipboard(&link).await {
                        Ok(_) => ok("invite link copied"),
                        Err(_) => err("could not copy it — select the link instead".into()),
                    }
                });
            };
            Some(
                view! {
                    <div class="dim">
                        "or send a friend this link: it opens zink in their browser, \
                         ready to add you"
                    </div>
                    <div id="invite-link">{link}</div>
                    <button class="secondary" on:click=copy>
                        "copy invite link"
                    </button>
                },
            )
        }}
        {web_app_setting(web_app, ok, err)}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::link;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    fn link__should_carry_the_code_in_the_fragment() {
        // Given
        let web_app = "https://zink.example/app/";

        // When
        let link = link(web_app, "ZINK:ABC234");

        // Then
        assert_eq!(
            link.as_deref(),
            Some("https://zink.example/app/#ZINK:ABC234")
        );
    }

    #[wasm_bindgen_test]
    fn link__should_replace_a_fragment_the_address_came_with() {
        // Given
        let web_app = " https://zink.example#ZINK:SOMEONEELSE ";

        // When
        let link = link(web_app, "ZINK:ABC234");

        // Then
        assert_eq!(link.as_deref(), Some("https://zink.example/#ZINK:ABC234"));
    }

    #[wasm_bindgen_test]
    fn link__should_refuse_what_is_not_a_web_address() {
        // Given
        let not_web = ["", "zink.example", "javascript:alert(1)", "file:///etc"];

        // When
        let links = not_web.map(|address| link(address, "ZINK:ABC234"));

        // Then
        assert_eq!(links, [None, None, None, None]);
    }
}
