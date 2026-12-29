//! What can be done about a key that is no contact: see who it might be,
//! ask, add, ignore — or recognize it as a device of my own.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{
    AddPreview, PersonRef, RecordPreview, StrangerInfo, SubjectAsk, WhoIsCandidate, WhoIsReport,
};

use super::Loaded;
use crate::invoke;
use crate::people::SameName;

/// Arguments of the commands that take a contact code.
#[derive(Serialize)]
struct Payload<'a> {
    payload: &'a str,
}

/// Arguments of the commands that ask or decide about one key.
#[derive(Serialize)]
struct Subject {
    subject: String,
}

/// Preview, then decide. Nothing here runs by itself: asking anyone tells
/// them something, and the buttons say what.
#[component]
pub(super) fn StrangerActs(info: StrangerInfo, loaded: Loaded) -> impl IntoView {
    let shell = loaded.shell;
    let StrangerInfo {
        key,
        candidates,
        dismissed,
        pair_back,
    } = info;
    let key = StoredValue::new(key.0);
    // A candidate whose name is taken, awaiting "someone new, or a device
    // of theirs?" (project 15): the payload, the name, who has it.
    let same_name = RwSignal::new(None::<(String, String, Vec<PersonRef>)>);

    // Promote a candidate record to a contact (the explicit add). The
    // target stays the key — re-fetching lands on the person variant now.
    let store = move |payload: String, device_of: Option<String>| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
                device_of: Option<&'a str>,
            }
            let args = Args {
                payload: &payload,
                device_of: device_of.as_deref(),
            };
            match invoke::invoke::<PersonRef>("add_contact", &args).await {
                Ok(PersonRef { label, .. }) => {
                    same_name.set(None);
                    shell.reload.run(());
                    shell.ok.run((format!("added {label}"),));
                    loaded.load().await;
                }
                Err(e) => shell.err.run((e,)),
            }
        });
    };
    let add = move |payload: String| {
        spawn_local(async move {
            let args = Payload { payload: &payload };
            match invoke::invoke::<AddPreview>("preview_contact", &args).await {
                Ok(preview) if preview.same_name.is_empty() => store(payload, None),
                Ok(preview) => same_name.set(Some((
                    payload,
                    preview.name.unwrap_or_default(),
                    preview.same_name,
                ))),
                Err(e) => shell.err.run((e,)),
            }
        });
    };

    // The bootstrap's direct rung (S3b): ask the subject about themself —
    // the only query that works with no mutual contact (the onboarding
    // case). The dial is a liveness receipt, so the button copy owns it;
    // each outcome is worded distinctly, never collapsed to a shrug.
    let ask_them = move |_| {
        spawn_local(async move {
            let args = Subject {
                subject: key.get_value(),
            };
            let outcome = invoke::invoke::<SubjectAsk>("ask_subject", &args).await;
            let said = match outcome {
                Ok(SubjectAsk::Answered) => "they answered — review below, then add",
                Ok(SubjectAsk::Nothing) => {
                    "reached them — nothing served; they may not have added you"
                }
                Ok(SubjectAsk::Unreachable) => {
                    "couldn't reach them — try again when they're online"
                }
                Err(e) => return shell.err.run((e,)),
            };
            shell.ok.run((said.to_string(),));
            loaded.load().await;
        });
    };

    // The stranger bootstrap (D1b): ask every dialable contact — the one
    // deliberately broad query, and it stays a button.
    let ask_everyone = move |_| {
        spawn_local(async move {
            let args = Subject {
                subject: key.get_value(),
            };
            match invoke::invoke::<WhoIsReport>("who_is", &args).await {
                Ok(report) => {
                    shell.ok.run((format!(
                        "{} answer(s) (asked {}, {} unreachable)",
                        report.answers, report.asked, report.unreachable
                    ),));
                    loaded.load().await;
                }
                Err(e) => shell.err.run((e,)),
            }
        });
    };

    let ignore = move |_| {
        let args = Subject {
            subject: key.get_value(),
        };
        let done = "ignored — the key keeps rendering as itself";
        loaded.act("dismiss", args, done.to_string());
    };

    view! {
        {candidates
            .into_iter()
            .map(|candidate| {
                let WhoIsCandidate { name, provenance, payload, .. } = candidate;
                view! {
                    <div class="row">
                        <b>{name}</b>
                        <span class="dim">{provenance}</span>
                        {payload
                            .map(|payload| {
                                view! {
                                    <button on:click=move |_| add(
                                        payload.clone(),
                                    )>"add as contact"</button>
                                }
                            })}
                    </div>
                }
            })
            .collect::<Vec<_>>()}
        {move || {
            same_name
                .get()
                .map(|(payload, name, people)| {
                    let payload = StoredValue::new(payload);
                    let choose = move |device_of: Option<String>| {
                        store(payload.get_value(), device_of)
                    };
                    view! { <SameName name=name people=people choose=choose /> }
                })
        }}
        <button class="secondary" on:click=ask_them>
            "ask them who they are — they'll know you asked"
        </button>
        <button class="secondary" on:click=ask_everyone>
            "who is this? — asks all your contacts"
        </button>
        {(!dismissed)
            .then(|| {
                view! {
                    <button class="secondary" on:click=ignore>
                        "ignore"
                    </button>
                }
            })}
        {pair_back.map(|payload| view! { <PairBack payload=payload loaded=loaded /> })}
    }
}

/// The key says it is one of my own devices (multi-device.md §3). Its name
/// and fingerprint are shown first; nothing is signed until the confirm.
#[component]
fn PairBack(payload: String, loaded: Loaded) -> impl IntoView {
    let shell = loaded.shell;
    let payload = StoredValue::new(payload);
    let preview = RwSignal::new(None::<RecordPreview>);

    let review = move |_| {
        spawn_local(async move {
            let payload = payload.get_value();
            let args = Payload { payload: &payload };
            match invoke::invoke::<RecordPreview>("inspect_record", &args).await {
                Ok(decoded) => preview.set(Some(decoded)),
                Err(e) => shell.err.run((e,)),
            }
        });
    };
    let recognize = move |_| {
        spawn_local(async move {
            let payload = payload.get_value();
            let args = Payload { payload: &payload };
            match invoke::invoke::<String>("recognize_device", &args).await {
                Ok(name) => {
                    shell.reload.run(());
                    shell.ok.run((format!(
                        "recognized {name} as your device — old messages re-wrap \
                         in the background"
                    ),));
                    shell.back.run(());
                }
                Err(e) => shell.err.run((e,)),
            }
        });
    };

    view! {
        <div class="row">
            <span class="dim">"this key says it's one of YOUR devices"</span>
        </div>
        <button on:click=review>"review & pair back"</button>
        {move || {
            preview
                .get()
                .map(|decoded| {
                    let name = decoded.name.unwrap_or_else(|| "(unnamed)".to_string());
                    view! {
                        // The one real risk (multi-device.md §3): confirm
                        // the fingerprint before signing.
                        <div class="row">
                            <b>{name}</b>
                        </div>
                        <div class="dim" id="record-text">{decoded.key.0}</div>
                        <div class="dim">
                            "compare this fingerprint with the key shown in the other \
                             device's Me view"
                        </div>
                        <button on:click=recognize>"this is my device — recognize it"</button>
                        <button class="secondary" on:click=move |_| preview.set(None)>
                            "cancel"
                        </button>
                    }
                })
        }}
    }
}
