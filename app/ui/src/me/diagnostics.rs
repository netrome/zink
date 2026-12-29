//! Under the hood: which build this is, who it is to the network, and what
//! it recorded. Shown and copied, never sent anywhere.

use leptos::prelude::*;
use leptos::task::spawn_local;
use zink_app_dto::{AppState, Wake};

use super::Me;
use crate::chat::{day_label, time_of};
use crate::widgets::CopyButton;
use crate::{NoArgs, invoke};

const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("ZINK_BUILD_INFO"),
    ")"
);

#[component]
pub(super) fn Diagnostics(me: Me) -> impl IntoView {
    // Read once: a log that moves cannot be read or copied.
    let page = RwSignal::new(None::<(AppState, zink_app_dto::Diagnostics)>);
    spawn_local(async move {
        let read = async {
            let state = invoke::invoke::<AppState>("app_state", &NoArgs {}).await?;
            let recorded = invoke::invoke("read_diagnostics", &NoArgs {}).await?;
            Ok::<_, String>((state, recorded))
        };
        match read.await {
            Ok(read) => {
                let _ = page.try_set(Some(read));
            }
            Err(e) => me.shell.err.run((e,)),
        }
    });
    move || {
        let (state, recorded) = page.get()?;
        let key = state.my_key.0;
        let wakes = recorded
            .wakes
            .map(|wakes| wakes.iter().map(wake_line).collect::<Vec<_>>());
        let everything = report(
            &key,
            &state.relays,
            wakes.as_deref(),
            recorded.log.as_deref(),
        );
        Some(view! {
            <CopyButton label="copy all of this" text=everything shell=me.shell />
            <div class="dim">
                "it can name your contacts, with their keys and network addresses, but \
                 never what anyone writes. mind who you send it to"
            </div>
            <h3>"version"</h3>
            <div class="dim">{VERSION}</div>
            <h3>"this device's key"</h3>
            <div id="record-text">{key}</div>
            <h3>"relays"</h3>
            {state
                .relays
                .into_iter()
                .map(|spec| view! { <div id="record-text">{spec}</div> })
                .collect::<Vec<_>>()}
            {wakes
                .map(|wakes| {
                    view! {
                        <h3>"woken by a push"</h3>
                        {wakes.is_empty().then(|| view! { <div class="dim">"not yet"</div> })}
                        {wakes
                            .into_iter()
                            .map(|wake| view! { <div class="dim">{wake}</div> })
                            .collect::<Vec<_>>()}
                    }
                })}
            {recorded
                .log
                .map(|log| {
                    view! {
                        <h3>"log"</h3>
                        <pre class="log">{log}</pre>
                    }
                })}
        })
    }
}

fn wake_line(wake: &Wake) -> String {
    format!(
        "{} {} · {}",
        day_label(wake.at_ms),
        time_of(wake.at_ms),
        wake.summary
    )
}

/// The page as text, for the clipboard.
fn report(key: &str, relays: &[String], wakes: Option<&[String]>, log: Option<&str>) -> String {
    let mut text = format!("zink {VERSION}\nkey: {key}\n");
    for relay in relays {
        text.push_str(&format!("relay: {relay}\n"));
    }
    for wake in wakes.unwrap_or_default() {
        text.push_str(&format!("{wake}\n"));
    }
    if let Some(log) = log {
        text.push_str(&format!("\n{log}"));
    }
    text
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::report;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    fn report__should_hold_everything_the_page_shows() {
        // Given
        let relays = ["ab12@203.0.113.9:1".to_string()];
        let wakes = ["today 10:00 · wake: 1 msgs".to_string()];

        // When
        let full = report("cd34", &relays, Some(&wakes), Some("a log line\n"));
        let in_a_browser = report("cd34", &relays, None, None);

        // Then
        for part in ["cd34", &relays[0], &wakes[0], "a log line"] {
            assert!(full.contains(part), "{part} is missing from {full}");
        }
        assert!(in_a_browser.ends_with("relay: ab12@203.0.113.9:1\n"));
    }
}
