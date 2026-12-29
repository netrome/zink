//! Controls the pages under a profile share.

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use zink_app_dto::Key;

use crate::icons::{self, Glyph, IconButton};
use crate::person::Shell;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["navigator", "clipboard"], js_name = writeText, catch)]
    async fn write_to_clipboard(text: &str) -> Result<JsValue, JsValue>;
}

/// A key as it is abbreviated everywhere.
pub(crate) fn short_key(key: &Key) -> String {
    format!("{}…", key.0.chars().take(8).collect::<String>())
}

/// A row that leads to a page further in.
#[component]
pub(crate) fn LinkRow(
    #[prop(into)] name: String,
    /// What can be said already, at the row's end.
    #[prop(optional, into)]
    detail: String,
    press: impl Fn() + Send + 'static,
) -> impl IntoView {
    view! {
        <button class="link-row" on:click=move |_| press()>
            <span>{name}</span>
            <span class="dim">{detail}</span>
            <Glyph icon=icons::FORWARD />
        </button>
    }
}

/// The top of a page further in: the way back, what it is, whose.
#[component]
pub(crate) fn TopBar(
    #[prop(into)] title: Signal<String>,
    /// Whose, when the page is not mine.
    #[prop(optional, into)]
    subtitle: Signal<String>,
    back: impl Fn() + Send + 'static,
) -> impl IntoView {
    view! {
        <div class="top-bar">
            <IconButton icon=icons::BACK name="back" press=back />
            <div>
                <h2>{move || title.get()}</h2>
                <div class="dim">{move || subtitle.get()}</div>
            </div>
        </div>
    }
}

/// A destructive act: the first tap arms it, the second does it.
/// Armed-forever is a footgun (S4), so an untouched confirm disarms itself.
#[component]
pub(crate) fn ConfirmButton(
    label: &'static str,
    confirm: &'static str,
    act: impl Fn() + Send + 'static,
) -> impl IntoView {
    let armed = RwSignal::new(false);
    let press = move |_| {
        if armed.get_untracked() {
            armed.set(false);
            return act();
        }
        armed.set(true);
        set_timeout(
            // The page may be gone by then, and its signals with it.
            move || {
                let _ = armed.try_set(false);
            },
            std::time::Duration::from_secs(4),
        );
    };
    view! {
        <button class="danger" on:click=press>
            {move || if armed.get() { confirm } else { label }}
        </button>
    }
}

/// A setting that is on or off, saved by its tick.
#[component]
pub(crate) fn Tick(
    label: String,
    ticked: bool,
    change: impl Fn(bool) + Send + 'static,
) -> impl IntoView {
    view! {
        <label class="tick">
            <input
                type="checkbox"
                prop:checked=ticked
                on:change=move |ev| change(event_target_checked(&ev))
            />
            {label}
        </label>
    }
}

/// Copies `text`. A webview may refuse the clipboard; the text is then
/// shown, to be selected by hand.
#[component]
pub(crate) fn CopyButton(label: &'static str, text: String, shell: Shell) -> impl IntoView {
    let refused = RwSignal::new(false);
    let text = StoredValue::new(text);
    let copy = move |_| {
        spawn_local(async move {
            match write_to_clipboard(&text.get_value()).await {
                Ok(_) => shell.ok.run(("copied".to_string(),)),
                Err(_) => {
                    let _ = refused.try_set(true);
                    shell
                        .err
                        .run(("could not copy it — select the text instead".to_string(),));
                }
            }
        });
    };
    view! {
        <button class="secondary" on:click=copy>
            {label}
        </button>
        {move || refused.get().then(|| view! { <div id="record-text">{text.get_value()}</div> })}
    }
}
