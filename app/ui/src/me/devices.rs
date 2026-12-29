//! My devices: this one's fingerprint, the others, and linking one more
//! (multi-device.md §3).

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{Key, RELAY_QR_PREFIX, RecordPreview};

use super::{Me, MeSection};
use crate::invoke;
use crate::scanner::{ScanOverlay, Scanner};
use crate::widgets::{ConfirmButton, LinkRow, short_key};

#[component]
pub(super) fn Devices(me: Me) -> impl IntoView {
    move || {
        let state = me.state.get()?;
        let none = state.devices.is_empty();
        Some(view! {
            <h3>"this device"</h3>
            // What another device confirms against when it links this one.
            <div class="dim">"fingerprint"</div>
            <div class="dim" id="record-text">{state.my_key.0}</div>
            <h3>"your other devices"</h3>
            {none.then(|| view! { <div class="dim">"none linked yet"</div> })}
            {state
                .devices
                .into_iter()
                .map(|device| {
                    view! {
                        <LinkRow
                            name=device.name
                            detail=short_key(&device.key)
                            press=move || me.open(MeSection::Device(device.key.clone()))
                        />
                    }
                })
                .collect::<Vec<_>>()}
            <LinkRow name="link a device" press=move || me.open(MeSection::LinkDevice) />
        })
    }
}

/// Another device of mine. Two ways to let go of it (web-of-trust.md §6):
/// losing interest, which is local, and declaring it compromised, which is
/// published.
#[component]
pub(super) fn Device(key: Key, me: Me) -> impl IntoView {
    #[derive(Serialize)]
    struct Args {
        key: String,
    }
    let name = {
        let key = key.clone();
        move || {
            me.state.with(|state| {
                let devices = &state.as_ref()?.devices;
                let device = devices.iter().find(|device| device.key == key)?;
                Some(device.name.clone())
            })
        }
    };
    let fingerprint = key.0.clone();
    let key = StoredValue::new(key.0);
    let args = move || Args {
        key: key.get_value(),
    };
    let back = me.leaving();
    let unlink = move |_| {
        let done = "unlinked — local only, nothing published";
        me.act("unrecognize_device", args(), done, back);
    };
    let repudiate = move || {
        let done = "marked compromised — published in your record; contacts learn it from \
                    their next pull";
        me.act("repudiate_key", args(), done, back);
    };
    view! {
        <h3>{name}</h3>
        <div class="dim">"fingerprint"</div>
        <div class="dim" id="record-text">{fingerprint}</div>
        <h3>"not yours any more?"</h3>
        <button class="secondary" on:click=unlink>
            "unlink"
        </button>
        <div class="dim">"lost or in someone else's hands? tell your contacts too:"</div>
        <ConfirmButton
            label="mark compromised"
            confirm="⚠ confirm — mark compromised"
            act=repudiate
        />
    }
}

/// Link another device: its code is previewed, name and fingerprint, and
/// nothing is signed until the explicit confirm.
#[component]
pub(super) fn LinkDevice(me: Me) -> impl IntoView {
    #[derive(Serialize)]
    struct Args {
        payload: String,
    }
    let pasted = RwSignal::new(String::new());
    let found = RwSignal::new(None::<(String, RecordPreview)>);

    let preview = move |payload: String| {
        if payload.trim().starts_with(RELAY_QR_PREFIX) {
            return me
                .shell
                .err
                .run(("that's a relay's code — add it in settings".to_string(),));
        }
        spawn_local(async move {
            let args = Args { payload };
            match invoke::invoke::<RecordPreview>("inspect_record", &args).await {
                Ok(decoded) => {
                    let _ = found.try_set(Some((args.payload, decoded)));
                }
                Err(e) => me.shell.err.run((e,)),
            }
        });
    };
    let back = me.leaving();
    let recognize = move |payload: String| {
        let done = "linked — link back from it too, so both sides agree";
        me.act("recognize_device", Args { payload }, done, back);
    };
    let scanner = Scanner::new(preview, move |e| me.shell.err.run((e,)));

    view! {
        <div class="dim">
            "on your other device, open Me → show my code. linking is one-way, so \
             afterwards link this device from that one too"
        </div>
        <button on:click=move |_| scanner.start()>"scan its QR"</button>
        <textarea
            rows="2"
            placeholder="or paste its code"
            prop:value=move || pasted.get()
            on:input=move |ev| pasted.set(event_target_value(&ev))
        />
        <button class="secondary" on:click=move |_| preview(pasted.get_untracked())>
            "link from pasted code"
        </button>
        {move || {
            found
                .get()
                .map(|(payload, decoded)| {
                    let name = decoded.name.unwrap_or_else(|| "(unnamed)".to_string());
                    view! {
                        <div class="wild">
                            <h3>{format!("is \u{201c}{name}\u{201d} your device?")}</h3>
                            // The one real risk: compare against the key
                            // the other device shows before signing.
                            <div class="dim">
                                "its Me → devices page must show this same fingerprint"
                            </div>
                            <div class="dim" id="record-text">{decoded.key.0}</div>
                            <button on:click=move |_| recognize(payload.clone())>
                                "yes, this is my device"
                            </button>
                            <button class="secondary" on:click=move |_| found.set(None)>
                                "cancel"
                            </button>
                        </div>
                    }
                })
        }}
        <ScanOverlay scanner=scanner hint="point the camera at your other device's code" />
    }
}
