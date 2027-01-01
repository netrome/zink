//! How this device behaves: the online marker, notifications, where my
//! messages wait. Every change is saved where it is made.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{RELAY_QR_PREFIX, is_contact_code};

use super::{Me, MeSection};
use crate::profile::{save_profile, stored_profile};
use crate::scanner::{ScanOverlay, Scanner};
use crate::widgets::{ConfirmButton, LinkRow, Tick};

#[component]
pub(super) fn Settings(me: Me) -> impl IntoView {
    let set_presence = move |enabled: bool| {
        #[derive(Serialize)]
        struct Args {
            enabled: bool,
        }
        me.act("set_presence", Args { enabled }, "saved", || {});
    };
    view! {
        <h3>"online marker"</h3>
        {move || {
            let on = me.state.with(|state| state.as_ref().is_none_or(|state| state.presence));
            view! {
                <Tick label="show when i'm here".to_string() ticked=on change=set_presence />
                <div class="dim">
                    {if on {
                        "your contacts see a dot by your name while you have zink open"
                    } else {
                        "your contacts see no dot for you. they can still tell this device is reachable by writing to it"
                    }}
                </div>
            }
        }}
        {crate::notification_setting()}
        <h3>"your relays"</h3>
        <div class="dim">"where your messages wait when you're offline"</div>
        {move || {
            let relays = me
                .state
                .with(|state| state.as_ref().map(|state| state.relays.clone()))
                .unwrap_or_default();
            relays
                .into_iter()
                .map(|spec| {
                    view! {
                        <LinkRow
                            name=relay_name(&spec)
                            press=move || me.open(MeSection::Relay(spec.clone()))
                        />
                    }
                })
                .collect::<Vec<_>>()
        }}
        <LinkRow name="add a relay" press=move || me.open(MeSection::AddRelay) />
        {crate::invite::web_app_setting(me.shell)}
        {crate::reactions::settings(me.shell)}
        <h3>"under the hood"</h3>
        <LinkRow name="diagnostics" press=move || me.open(MeSection::Diagnostics) />
    }
}

/// A relay spec (`<id>@<ip:port>#<url>`) as a person would say it: the host
/// of its URL, else the address it is dialled at.
fn relay_name(spec: &str) -> String {
    let (mailbox, url) = spec.split_once('#').unwrap_or((spec, ""));
    let host = web_sys::Url::new(url).map(|url| url.host());
    match host {
        Ok(host) if !host.is_empty() => host,
        _ => mailbox
            .split_once('@')
            .map_or(mailbox, |(_, address)| address)
            .to_string(),
    }
}

#[component]
pub(super) fn Relay(spec: String, me: Me) -> impl IntoView {
    let name = relay_name(&spec);
    let shown = spec.clone();
    let saving = Saving::new(me);
    let remove = move || {
        let spec = spec.clone();
        saving.relays("relay removed", move |relays| {
            relays.retain(|relay| *relay != spec);
            Ok(())
        });
    };
    view! {
        <h3>{name}</h3>
        <div class="dim" id="record-text">{shown}</div>
        <h3>"remove"</h3>
        <div class="dim">"messages friends still send there won't reach you"</div>
        <ConfirmButton
            label="remove this relay"
            confirm="⚠ confirm — remove this relay"
            act=remove
        />
    }
}

#[component]
pub(super) fn AddRelay(me: Me) -> impl IntoView {
    let typed = RwSignal::new(String::new());
    let saving = Saving::new(me);
    let add = move |code: String| {
        let code = code.trim();
        if is_contact_code(code) {
            return me
                .shell
                .err
                .run(("that's a person's code — add them from People".to_string(),));
        }
        let spec = code.strip_prefix(RELAY_QR_PREFIX).unwrap_or(code).trim();
        if spec.is_empty() {
            return;
        }
        let spec = spec.to_string();
        saving.relays("relay added", move |relays| {
            if relays.contains(&spec) {
                return Err("that relay is already yours".to_string());
            }
            relays.push(spec);
            Ok(())
        });
    };
    let scanner = Scanner::new(add, move |e| me.shell.err.run((e,)));
    view! {
        <div class="dim">"one you run, or one a friend shares"</div>
        <button on:click=move |_| scanner.start()>"scan a relay QR"</button>
        <input
            placeholder="or paste a relay code"
            prop:value=move || typed.get()
            on:input=move |ev| typed.set(event_target_value(&ev))
        />
        <button
            class="secondary"
            disabled=move || saving.busy.get()
            on:click=move |_| add(typed.get_untracked())
        >
            {move || if saving.busy.get() { "adding…" } else { "add" }}
        </button>
        <ScanOverlay scanner=scanner hint="point the camera at a relay's QR" />
    }
}

/// A page's change to my relays, on its way. Saving registers with the
/// relays, so one that does not answer keeps it going for a while.
#[derive(Clone, Copy)]
struct Saving<L> {
    me: Me,
    busy: RwSignal<bool>,
    leave: L,
}

impl Saving<()> {
    fn new(me: Me) -> Saving<impl Fn() + Copy + Send + Sync + 'static> {
        Saving {
            me,
            busy: RwSignal::new(false),
            leave: me.leaving(),
        }
    }
}

impl<L: Fn() + Copy + 'static> Saving<L> {
    /// Save my relays with `change` made to them, say `done` and go back.
    /// Dropped while an earlier change is on its way.
    fn relays(
        self,
        done: &'static str,
        change: impl FnOnce(&mut Vec<String>) -> Result<(), String> + 'static,
    ) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        let shell = self.me.shell;
        spawn_local(async move {
            let outcome = async {
                // The profile is saved whole, so what is not being changed
                // goes back as it is stored now, not as this page last saw it.
                let mut profile = stored_profile().await?;
                change(&mut profile.relays)?;
                save_profile(&profile).await
            };
            let outcome = outcome.await;
            let _ = self.busy.try_set(false);
            match outcome {
                Ok(()) => {
                    shell.reload.run(());
                    shell.ok.run((done.to_string(),));
                    (self.leave)();
                }
                Err(e) => shell.err.run((e,)),
            }
        });
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::relay_name;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    fn relay_name__should_be_the_urls_host_or_else_the_dialled_address() {
        // Given
        let specs = [
            "ab12@[2a01:4f9::2]:42041#https://zink.example.org",
            "ab12@203.0.113.9:1#http://127.0.0.1:4401/",
            "ab12@203.0.113.9:4400",
            "ab12@203.0.113.9:4400#not a url",
            "nonsense",
        ];

        // When
        let names = specs.map(relay_name);

        // Then
        assert_eq!(
            names,
            [
                "zink.example.org",
                "127.0.0.1:4401",
                "203.0.113.9:4400",
                "203.0.113.9:4400",
                "nonsense",
            ]
        );
    }
}
