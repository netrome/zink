use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{
    AddPreview, AppState, MailboxAnswers, PersonRef, QrPayload, RELAY_QR_PREFIX, RelayOffer,
    is_contact_code,
};

use crate::{NoArgs, image, invoke};

/// First-run onboarding (U7): a calm name → relay → your-code sequence, one
/// question per step and no tab bar, replacing the drop-into-the-full-Me-screen
/// first run. Reuses the profile / relay / avatar plumbing.
///
/// The relay step also takes a **friend's code** (project 11 S9): a newcomer
/// rarely has a relay of their own, but the friend who invited them does,
/// and the friend's code names it. Using it is offered, never assumed, and
/// the friend becomes the first contact either way.
///
/// A newcomer who arrived by **invite link** gets all of that on one screen
/// (project 12): a name, and **join**, with the friend's relays named
/// beneath it. Join is the confirmation; the full steps stay one tap away.
#[derive(Clone, Copy, PartialEq)]
enum OnboardStep {
    /// The invite's one screen. Blank until the invite has been read.
    Join,
    Identity,
    Relay,
    Code,
}

/// A friend's code given during setup.
#[derive(Clone)]
struct Friend {
    payload: String,
    /// What they call themselves, if the code says.
    name: Option<String>,
    /// Their relays, offered as ours.
    offers: Vec<RelayOffer>,
    /// Whether the offer has been taken or turned down.
    answered: bool,
}

impl Friend {
    fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| "your friend".into())
    }
}

#[component]
pub(crate) fn OnboardingView(
    state: RwSignal<Option<AppState>>,
    /// A friend's code that arrived by invite link (S10).
    invite: RwSignal<Option<String>>,
    reload: impl Fn() + Copy + Send + 'static,
    on_done: impl Fn() + Copy + Send + 'static,
    /// Setup ended by joining a friend, the person they were added as: the next
    /// thing to do is write to them.
    on_joined: impl Fn(PersonRef) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let step = RwSignal::new(if invite.with_untracked(Option::is_some) {
        OnboardStep::Join
    } else {
        OnboardStep::Identity
    });
    let name = RwSignal::new(String::new());
    // The S1 split, asked as two calm questions: the name is the person,
    // the device label the device ("phone", "laptop") — optional.
    let device_label = RwSignal::new(String::new());
    let relays = RwSignal::new(Vec::<String>::new());
    let new_relay = RwSignal::new(String::new());
    let avatar_preview = RwSignal::new(None::<String>);
    let qr = RwSignal::new(None::<QrPayload>);
    let friend = RwSignal::new(None::<Friend>);
    // True while the friend's relays are being asked for a mailbox.
    let asking = RwSignal::new(false);
    // Whether a relay asked for a mailbox said no. Its operator can only
    // change that knowing this device's key, which no other setup step
    // shows.
    let turned_away = RwSignal::new(false);
    // The name the friend was added under, for the last step.
    let added = RwSignal::new(None::<String>);

    // Optional avatar (D1d): stored + claimed now; it pushes once a relay
    // exists (the app-startup re-push covers the gap).
    let pick_avatar = move |ev: leptos::ev::Event| {
        let input = event_target::<web_sys::HtmlInputElement>(&ev);
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return;
        };
        spawn_local(async move {
            let (b64, preview) = match image::prepare_avatar(&file).await {
                Ok(prepared) => prepared,
                Err(e) => return err(e),
            };
            #[derive(Serialize)]
            struct Args<'a> {
                image: &'a str,
            }
            let args = Args { image: &b64 };
            match invoke::invoke::<usize>("set_avatar", &args).await {
                Ok(_) => avatar_preview.set(Some(preview)),
                Err(e) => err(e),
            }
        });
    };

    // Accepts the `ZINK-RELAY:` prefixed form too (R4): scan and paste feed
    // the same door.
    let stage_relay = move |spec: &str| {
        let value = spec
            .trim()
            .strip_prefix(RELAY_QR_PREFIX)
            .unwrap_or(spec.trim())
            .trim()
            .to_string();
        if value.is_empty() {
            return;
        }
        relays.update(|list| {
            if !list.contains(&value) {
                list.push(value);
            }
        });
    };
    // A friend's code: look at it (nothing is stored yet — there is no
    // profile to store against) and put its relays on offer. One that came
    // by link and names a relay gets the one-screen join, unless setup is
    // already past its first step.
    let take_friend = move |payload: String, by_link: bool| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
            }
            let args = Args { payload: &payload };
            match invoke::invoke::<AddPreview>("preview_contact", &args).await {
                Ok(preview) => {
                    let has_relay = !preview.adoptable_relays.is_empty();
                    friend.set(Some(Friend {
                        payload,
                        name: preview.name,
                        answered: !has_relay,
                        offers: preview.adoptable_relays,
                    }));
                    if step.get_untracked() != OnboardStep::Relay {
                        step.set(if by_link && has_relay {
                            OnboardStep::Join
                        } else {
                            OnboardStep::Identity
                        });
                    }
                }
                Err(e) => {
                    if step.get_untracked() == OnboardStep::Join {
                        step.set(OnboardStep::Identity);
                    }
                    err(e);
                }
            }
        });
    };
    Effect::new(move |_| {
        if let Some(code) = invite.get() {
            invite.set(None);
            take_friend(code, true);
        }
    });
    // The confirmed adoption: ask their relays for a mailbox, and stage the
    // ones that say yes. A relay that refuses is named; the friend is
    // added at the end regardless.
    let use_their_relays = move |_| {
        let Some(given) = friend.get_untracked() else {
            return;
        };
        asking.set(true);
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
            }
            let args = Args {
                payload: &given.payload,
            };
            let answers = invoke::invoke::<MailboxAnswers>("request_mailboxes", &args).await;
            asking.set(false);
            match answers {
                Ok(answers) => {
                    for spec in &answers.granted {
                        stage_relay(spec);
                    }
                    if !answers.declined.is_empty() {
                        turned_away.set(true);
                        err(answers.declined.join("; "));
                    }
                    friend.update(|friend| {
                        if let Some(friend) = friend {
                            friend.answered = true;
                        }
                    });
                }
                Err(e) => err(e),
            }
        });
    };
    let decline_their_relays = move |_| {
        friend.update(|friend| {
            if let Some(friend) = friend {
                friend.answered = true;
            }
        });
    };
    let add_code = move |_| {
        let code = new_relay.get_untracked();
        if is_contact_code(&code) {
            take_friend(code, false);
        } else {
            stage_relay(&code);
        }
        new_relay.set(String::new());
    };
    let remove_relay = move |value: String| {
        relays.update(|list| list.retain(|relay| relay != &value));
    };

    // The relay scan (R4 in onboarding): the camera renders behind the
    // webview, so the `scanning` class makes the page transparent and the
    // overlay keeps a way out — same plumbing as `MeView` / `PeopleView`.
    let scanning = RwSignal::new(false);
    Effect::new(move |_| {
        if let Some(root) = document().document_element() {
            root.set_class_name(if scanning.get() { "scanning" } else { "" });
        }
    });
    let scan = move |_| {
        scanning.set(true);
        spawn_local(async move {
            #[derive(Serialize)]
            struct ScanArgs {
                windowed: bool,
                formats: Vec<&'static str>,
            }
            #[derive(serde::Deserialize)]
            struct Scanned {
                content: String,
            }
            if let Err(e) = invoke::invoke::<serde::de::IgnoredAny>(
                "plugin:barcode-scanner|request_permissions",
                &NoArgs {},
            )
            .await
            {
                scanning.set(false);
                return err(e);
            }
            let args = ScanArgs {
                windowed: true,
                formats: vec!["QR_CODE"],
            };
            let result = invoke::invoke::<Scanned>("plugin:barcode-scanner|scan", &args).await;
            scanning.set(false);
            match result {
                Ok(scanned) if scanned.content.trim().starts_with(RELAY_QR_PREFIX) => {
                    stage_relay(&scanned.content);
                }
                Ok(scanned) if is_contact_code(&scanned.content) => {
                    take_friend(scanned.content, false)
                }
                Ok(_) => err("that's not a zink code".into()),
                Err(e) => crate::scan_failed(err, e),
            }
        });
    };
    let cancel_scan = move |_| {
        spawn_local(async move {
            // Rejects the pending scan invoke, which resets `scanning`.
            let _ = invoke::invoke::<serde::de::IgnoredAny>(
                "plugin:barcode-scanner|cancel",
                &NoArgs {},
            )
            .await;
        });
    };

    let finish = move |_| {
        let (name, relays) = (name.get_untracked(), relays.get_untracked());
        if name.trim().is_empty() {
            return err("choose a name first".into());
        }
        if relays.is_empty() {
            return err("add at least one relay so friends can reach you".into());
        }
        let device_label = device_label.get_untracked();
        let friend = friend.get_untracked();
        spawn_local(async move {
            match save(&name, &relays, &device_label, friend.as_ref()).await {
                Ok((payload, first_contact)) => {
                    match first_contact {
                        Some(Ok(person)) => added.set(Some(person.label)),
                        Some(Err(e)) => err(e),
                        None => {}
                    }
                    reload();
                    qr.set(Some(payload));
                    step.set(OnboardStep::Code);
                }
                Err(e) => err(e),
            }
        });
    };
    // The invite's one tap: ask the friend's relays for a mailbox, and with
    // at least one, save and go write to the friend. With none there is no
    // relay to start on, so the full relay step takes over.
    let joining = RwSignal::new(false);
    let join = move |_| {
        let name = name.get_untracked();
        if name.trim().is_empty() {
            return err("choose a name first".into());
        }
        let Some(given) = friend.get_untracked() else {
            return;
        };
        joining.set(true);
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
            }
            let args = Args {
                payload: &given.payload,
            };
            let answers = invoke::invoke::<MailboxAnswers>("request_mailboxes", &args).await;
            let answers = match answers {
                Ok(answers) => answers,
                Err(e) => {
                    joining.set(false);
                    return err(e);
                }
            };
            for spec in &answers.granted {
                stage_relay(spec);
            }
            friend.update(|friend| {
                if let Some(friend) = friend {
                    friend.answered = true;
                }
            });
            if !answers.declined.is_empty() {
                turned_away.set(true);
                err(answers.declined.join("; "));
            }
            if answers.granted.is_empty() {
                joining.set(false);
                return step.set(OnboardStep::Relay);
            }
            let saved = save(&name, &relays.get_untracked(), "", Some(&given)).await;
            joining.set(false);
            match saved {
                Ok((_, Some(Ok(person)))) => on_joined(person),
                Ok((_, Some(Err(e)))) => {
                    err(e);
                    on_done();
                }
                Ok((_, None)) => on_done(),
                Err(e) => err(e),
            }
        });
    };

    view! {
        <main>
            {move || match step.get() {
                OnboardStep::Join => {
                    let Some(given) = friend.get() else {
                        return ().into_any();
                    };
                    let relays = given
                        .offers
                        .iter()
                        .map(|offer| offer.label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    view! {
                        <h3>"welcome to zink"</h3>
                        <div>{format!("{} invited you", given.label())}</div>
                        <div class="dim">"what should people call you?"</div>
                        <input
                            placeholder="your name"
                            prop:value=move || name.get()
                            on:input=move |ev| name.set(event_target_value(&ev))
                        />
                        <button on:click=join disabled=move || joining.get()>
                            {move || if joining.get() { "joining…" } else { "join" }}
                        </button>
                        <div class="dim">
                            {format!(
                                "your messages will be held at {relays}, as theirs are. \
                                 whoever runs it decides who gets a mailbox there.",
                            )}
                        </div>
                        <button
                            class="secondary"
                            on:click=move |_| step.set(OnboardStep::Identity)
                        >
                            "set up another way"
                        </button>
                    }
                        .into_any()
                }
                OnboardStep::Identity => {
                    view! {
                        <h3>"welcome to zink"</h3>
                        {move || {
                            friend
                                .get()
                                .map(|given| {
                                    view! {
                                        <div class="dim">
                                            {format!("{} will be your first contact", given.label())}
                                        </div>
                                    }
                                })
                        }}
                        <div class="dim">"what should people call you?"</div>
                        <input
                            placeholder="your name"
                            prop:value=move || name.get()
                            on:input=move |ev| name.set(event_target_value(&ev))
                        />
                        <div class="dim">"and this device? (optional)"</div>
                        <input
                            placeholder="phone, laptop…"
                            prop:value=move || device_label.get()
                            on:input=move |ev| device_label.set(event_target_value(&ev))
                        />
                        <div class="pending">
                            {move || {
                                avatar_preview
                                    .get()
                                    .map(|url| view! { <img class="avatar avatar-lg" src=url /> })
                            }}
                            <label class="dim">
                                "add a photo (optional): "
                                <input type="file" accept="image/*" on:change=pick_avatar />
                            </label>
                        </div>
                        <button on:click=move |_| {
                            if name.get_untracked().trim().is_empty() {
                                err("choose a name first".into());
                            } else {
                                step.set(OnboardStep::Relay);
                            }
                        }>"continue"</button>
                    }
                        .into_any()
                }
                OnboardStep::Relay => {
                    view! {
                        <h3>"your relay"</h3>
                        <div class="dim">
                            "a relay holds your messages when you're offline. add one you run, \
                             or scan or paste a friend's zink code to start on theirs."
                        </div>
                        {move || {
                            friend
                                .get()
                                .map(|given| {
                                    let who = given.label();
                                    if given.answered {
                                        return view! {
                                            <div class="dim">
                                                {format!("{who} will be in your people when you finish")}
                                            </div>
                                        }
                                            .into_any();
                                    }
                                    view! {
                                        <div class="panel">
                                            <div>{format!("start on {who}'s relay?")}</div>
                                            {given
                                                .offers
                                                .iter()
                                                .map(|offer| {
                                                    view! { <div class="dim">{offer.label.clone()}</div> }
                                                })
                                                .collect::<Vec<_>>()}
                                            <div class="dim">
                                                "it will hold your messages too. whoever runs it \
                                                 decides who gets a mailbox there."
                                            </div>
                                            <button
                                                on:click=use_their_relays
                                                disabled=move || asking.get()
                                            >
                                                {move || {
                                                    if asking.get() { "asking…" } else { "use their relay" }
                                                }}
                                            </button>
                                            <button class="secondary" on:click=decline_their_relays>
                                                "no thanks"
                                            </button>
                                        </div>
                                    }
                                        .into_any()
                                })
                        }}
                        {move || {
                            let key = state.get().filter(|_| turned_away.get())?.my_key;
                            Some(
                                view! {
                                    <div class="dim">
                                        "a relay that turned you away can let you in once \
                                         its operator has this device's key:"
                                    </div>
                                    <div id="record-text">{key.0}</div>
                                },
                            )
                        }}
                        {move || {
                            relays
                                .get()
                                .into_iter()
                                .map(|relay| {
                                    let value = relay.clone();
                                    view! {
                                        <div class="row">
                                            <span class="dim" id="record-text">{relay}</span>
                                            <button
                                                class="secondary"
                                                on:click=move |_| remove_relay(value.clone())
                                            >
                                                "remove"
                                            </button>
                                        </div>
                                    }
                                })
                                .collect::<Vec<_>>()
                        }}
                        <button on:click=scan>"scan a code"</button>
                        <input
                            placeholder="…or paste a relay code or a friend's code"
                            prop:value=move || new_relay.get()
                            on:input=move |ev| new_relay.set(event_target_value(&ev))
                        />
                        <button class="secondary" on:click=add_code>
                            "add"
                        </button>
                        <button on:click=finish>"finish setup"</button>
                        <button
                            class="secondary"
                            on:click=move |_| step.set(OnboardStep::Identity)
                        >
                            "back"
                        </button>
                    }
                        .into_any()
                }
                OnboardStep::Code => {
                    view! {
                        <h3>"you're all set"</h3>
                        <div class="dim">
                            "this is your code — let a friend scan it so they can reach you"
                        </div>
                        {move || {
                            qr.get()
                                .map(|record| {
                                    view! {
                                        <div id="qr" inner_html=record.svg></div>
                                        <div id="record-text">{record.text}</div>
                                    }
                                })
                        }}
                        {move || {
                            added
                                .get()
                                .map(|name| {
                                    view! {
                                        <div class="dim">{format!("{name} is in your people")}</div>
                                    }
                                })
                        }}
                        <button on:click=move |_| on_done()>"start chatting"</button>
                        <div class="dim">"add friends anytime from the People tab"</div>
                    }
                        .into_any()
                }
            }}
            {move || {
                scanning
                    .get()
                    .then(|| {
                        view! {
                            <div class="scan-overlay">
                                <span>"point the camera at a relay's or a friend's QR"</span>
                                <button class="secondary" on:click=cancel_scan>
                                    "cancel"
                                </button>
                            </div>
                        }
                    })
            }}
        </main>
    }
}

/// Save the profile and, given the friend whose code started setup, add
/// them as the first contact whatever became of their relays. Answers the
/// new profile's code, and how adding the friend went: the person they were
/// added as, or why they were not.
async fn save(
    name: &str,
    relays: &[String],
    device_label: &str,
    friend: Option<&Friend>,
) -> Result<(QrPayload, Option<Result<PersonRef, String>>), String> {
    #[derive(Serialize)]
    struct Args<'a> {
        name: &'a str,
        relays: &'a [String],
        device_label: &'a str,
    }
    let args = Args {
        name,
        relays,
        device_label,
    };
    let code = invoke::invoke::<QrPayload>("set_profile", &args).await?;
    let Some(friend) = friend else {
        return Ok((code, None));
    };
    #[derive(Serialize)]
    struct Add<'a> {
        payload: &'a str,
    }
    let add = Add {
        payload: &friend.payload,
    };
    let added = invoke::invoke::<PersonRef>("add_contact", &add).await;
    Ok((code, Some(added)))
}
