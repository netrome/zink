use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{
    AddPreview, AppState, Key, MailboxAnswers, PersonRef, QrPayload, RELAY_QR_PREFIX, RelayOffer,
    SiblingOffer,
};

use crate::{NoArgs, avatar_data_url, invoke};

/// The R1 detour: a scanned/pasted record that belongs to an existing
/// contact, held for the user's explicit confirm before it replaces that
/// entry — the confirm card is the explicit act the overlap guard demands.
#[derive(Clone)]
struct PendingUpdate {
    payload: String,
    petname: String,
    changes: Vec<String>,
}

/// A new person's code, held for the user's say before it is added. Three
/// things put one here (project 11): this device has no home relay, and
/// the code names relays that could become ours too (S9); or the code came
/// by invite link, which any page can make, so opening one adds nobody on
/// its own (S10); or someone here already goes by their name (project 15).
#[derive(Clone)]
struct PendingAdd {
    payload: String,
    /// The name they would be added under, if known.
    name: Option<String>,
    /// Who already goes by that name.
    same_name: Vec<PersonRef>,
    /// Their relays, on offer as ours. Empty: there is only the add to
    /// confirm.
    offers: Vec<RelayOffer>,
}

/// The question a taken name asks (project 15): someone new, or another
/// device of someone already here? `choose` gets the person's id, or `None`
/// for someone new. Names are not unique, and a stranger can call
/// themselves anything, so the copy says to check.
#[component]
pub(crate) fn SameName(
    name: String,
    people: Vec<PersonRef>,
    choose: impl Fn(Option<String>) + Copy + Send + 'static,
) -> impl IntoView {
    view! {
        <div>{format!("you already have a {name}. is this someone new?")}</div>
        <div class="dim">
            "anyone can use any name — if they should be the same person, check with them first."
        </div>
        <button on:click=move |_| choose(None)>"someone new"</button>
        {people
            .into_iter()
            .map(|person| {
                let PersonRef { id, label } = person;
                view! {
                    <button class="secondary" on:click=move |_| choose(Some(id.clone()))>
                        {format!("another device of {label}")}
                    </button>
                }
            })
            .collect::<Vec<_>>()}
    }
}

/// The add-contact form's in-progress edits (S4, U8): App-lifetime signals,
/// so a tab bounce (which remounts the view) can't destroy typing.
#[derive(Clone, Copy)]
pub(crate) struct AddContactForm {
    pub adding: RwSignal<bool>,
    pub paste: RwSignal<String>,
    pub new_name: RwSignal<String>,
}

impl Default for AddContactForm {
    fn default() -> Self {
        Self {
            adding: RwSignal::new(false),
            paste: RwSignal::new(String::new()),
            new_name: RwSignal::new(String::new()),
        }
    }
}

/// "People" — your contacts. The list is a plain, tappable list (a row opens
/// the person-detail lens, U4); adding a contact (scan / paste) hides behind a
/// "+" so the list stays clean, and the per-contact trust actions moved onto
/// the detail screen. Its scan always adds a contact; the device-pairing scan
/// lives in `MeView`.
#[component]
pub(crate) fn PeopleView(
    state: RwSignal<Option<AppState>>,
    reload: impl Fn() + Copy + Send + 'static,
    form: AddContactForm,
    /// A code that arrived by invite link (S10), to be taken from here.
    invite: RwSignal<Option<String>>,
    open_person: impl Fn(String) + Copy + Send + 'static,
    ok: impl Fn(&str) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    // `adding` is whether the form is open (vs the plain list); `new_name`
    // is the optional petname to set at add time (my lens; empty → their
    // self-claimed name), for both the scan and paste paths.
    let AddContactForm {
        adding,
        paste,
        new_name,
    } = form;

    // A scanned record matching an existing contact, awaiting the confirm
    // card (R1) — Some switches the composer to the card.
    let pending = RwSignal::new(None::<PendingUpdate>);
    // A new person's code awaiting the user's say (S9, S10) — Some
    // switches the composer to that card.
    let adoption = RwSignal::new(None::<PendingAdd>);
    // True while the offered relays are being asked for a mailbox.
    let asking = RwSignal::new(false);

    // `but`: what went wrong beside the add (a relay that said no), told
    // together with the add so neither message buries the other.
    let add = move |payload: String, device_of: Option<String>, but: Option<String>| {
        let petname = new_name.get_untracked();
        let petname = (!petname.trim().is_empty()).then_some(petname);
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
                petname: Option<&'a str>,
                device_of: Option<&'a str>,
            }
            let args = Args {
                payload: &payload,
                petname: petname.as_deref(),
                device_of: device_of.as_deref(),
            };
            match invoke::invoke::<PersonRef>("add_contact", &args).await {
                Ok(PersonRef { label, .. }) => {
                    paste.set(String::new());
                    new_name.set(String::new());
                    adding.set(false);
                    adoption.set(None);
                    reload();
                    match but {
                        None => ok(&format!("added {label}")),
                        Some(but) => err(format!("added {label}, but {but}")),
                    }
                }
                Err(e) => err(e),
            }
        });
    };

    // Every scan/paste triages first (R1): a record overlapping a stored
    // contact detours to the confirm card instead of erroring on a petname
    // mismatch; a genuinely new one flows to the plain add. A relay code
    // (R4) is redirected — relays are yours, not a person. `confirm`: ask
    // before adding even where a scan would not, for a code the user did
    // not bring here themselves.
    let submit = move |payload: String, confirm: bool| {
        if payload.trim().starts_with(RELAY_QR_PREFIX) {
            return err("that's a relay code — add it from your page (me → your relays)".into());
        }
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
                petname: &'a str,
            }
            let args = Args {
                payload: &payload,
                petname: &new_name.get_untracked(),
            };
            match invoke::invoke::<AddPreview>("preview_contact", &args).await {
                Ok(preview) => match preview.updates {
                    Some(petname) => pending.set(Some(PendingUpdate {
                        payload,
                        petname,
                        changes: preview.changes,
                    })),
                    None if preview.adoptable_relays.is_empty()
                        && preview.same_name.is_empty()
                        && !confirm =>
                    {
                        add(payload, None, None)
                    }
                    None => adoption.set(Some(PendingAdd {
                        payload,
                        name: preview.name,
                        same_name: preview.same_name,
                        offers: preview.adoptable_relays,
                    })),
                },
                Err(e) => err(e),
            }
        });
    };

    Effect::new(move |_| {
        if let Some(code) = invite.get() {
            invite.set(None);
            submit(code, true);
        }
    });

    // The confirmed adoption: ask their relays for a mailbox, make the ones
    // that say yes our home relays, then add the contact — which happens
    // whatever the relays said.
    let adopt_and_add = move |device_of: Option<String>| {
        let Some(offer) = adoption.get_untracked() else {
            return;
        };
        let my_name = state.get_untracked().and_then(|state| state.name);
        asking.set(true);
        spawn_local(async move {
            #[derive(Serialize)]
            struct Ask<'a> {
                payload: &'a str,
            }
            #[derive(Serialize)]
            struct Profile<'a> {
                name: &'a str,
                relays: &'a [String],
            }
            let ask = Ask {
                payload: &offer.payload,
            };
            let answers = invoke::invoke::<MailboxAnswers>("request_mailboxes", &ask).await;
            let mut problems = match answers {
                Ok(answers) => {
                    let mut problems = answers.declined;
                    if let (Some(name), false) = (&my_name, answers.granted.is_empty()) {
                        let profile = Profile {
                            name,
                            relays: &answers.granted,
                        };
                        if let Err(e) = invoke::invoke::<QrPayload>("set_profile", &profile).await {
                            problems.push(e);
                        }
                    }
                    problems
                }
                Err(e) => vec![e],
            };
            asking.set(false);
            problems.dedup();
            let but = (!problems.is_empty()).then(|| problems.join("; "));
            add(offer.payload, device_of, but);
        });
    };
    let add_without_adopting = move |device_of: Option<String>| {
        if let Some(offer) = adoption.get_untracked() {
            add(offer.payload, device_of, None);
        }
    };

    let confirm_update = move |_| {
        let Some(update) = pending.get_untracked() else {
            return;
        };
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                payload: &'a str,
            }
            let args = Args {
                payload: &update.payload,
            };
            match invoke::invoke::<String>("update_contact", &args).await {
                Ok(petname) => {
                    pending.set(None);
                    paste.set(String::new());
                    new_name.set(String::new());
                    adding.set(false);
                    reload();
                    ok(&format!("updated {petname}"));
                }
                Err(e) => err(e),
            }
        });
    };

    // Contact avatars, lazily fetched per row (same pattern as the chat).
    let contact_avatars = RwSignal::new(HashMap::<Key, String>::new());
    Effect::new(move |_| {
        for contact in state.get().map(|state| state.contacts).unwrap_or_default() {
            let key = contact.key;
            if key.0.is_empty()
                || contact_avatars.with_untracked(|avatars| avatars.contains_key(&key))
            {
                continue;
            }
            contact_avatars.update(|avatars| {
                avatars.insert(key.clone(), String::new());
            });
            spawn_local(async move {
                if let Ok(Some(url)) = avatar_data_url(key.as_str()).await {
                    contact_avatars.update(|avatars| {
                        avatars.insert(key, url);
                    });
                }
            });
        }
    });

    // Offers from sibling devices (S6, lens-sync.md §6): rendered with
    // provenance; only the explicit accept below writes the contact store.
    let offers = RwSignal::new(Vec::<SiblingOffer>::new());
    let load_offers = move || {
        spawn_local(async move {
            if let Ok(list) = invoke::invoke::<Vec<SiblingOffer>>("lens_offers", &NoArgs {}).await {
                offers.set(list);
            }
        });
    };
    load_offers();
    let accept = move |subject: Key, device_of: Option<String>| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                subject: &'a str,
                device_of: Option<&'a str>,
            }
            let args = Args {
                subject: subject.as_str(),
                device_of: device_of.as_deref(),
            };
            match invoke::invoke::<PersonRef>("accept_offer", &args).await {
                Ok(PersonRef { label, .. }) => {
                    reload();
                    load_offers();
                    ok(&format!("added {label}"));
                }
                Err(e) => err(e),
            }
        });
    };
    let decline = move |subject: Key| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                subject: &'a str,
            }
            let args = Args {
                subject: subject.as_str(),
            };
            match invoke::invoke::<serde::de::IgnoredAny>("decline_offer", &args).await {
                Ok(_) => {
                    load_offers();
                    ok("dismissed — your other device keeps its own copy");
                }
                Err(e) => err(e),
            }
        });
    };

    // Scanning state drives the cancel overlay AND page transparency (see the
    // note in `MeView`). This scan always adds a contact.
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
                Ok(scanned) => submit(scanned.content, false),
                Err(e) => crate::scan_failed(err, e),
            }
        });
    };
    let cancel_scan = move |_| {
        spawn_local(async move {
            let _ = invoke::invoke::<serde::de::IgnoredAny>(
                "plugin:barcode-scanner|cancel",
                &NoArgs {},
            )
            .await;
        });
    };

    view! {
        <main>
            {move || {
                if let Some(update) = pending.get() {
                    // The update-confirm card (R1): the scanned code belongs
                    // to a stored contact — show what confirming changes.
                    view! {
                        <h3>"already a contact"</h3>
                        <div>"this code belongs to " <b>{update.petname.clone()}</b></div>
                        {if update.changes.is_empty() {
                            view! {
                                <div class="dim">"no name or relay changes"</div>
                            }
                                .into_any()
                        } else {
                            update
                                .changes
                                .iter()
                                .map(|change| {
                                    view! { <div class="dim">{change.clone()}</div> }
                                })
                                .collect::<Vec<_>>()
                                .into_any()
                        }}
                        <div class="dim">
                            {format!(
                                "your name for them stays “{}” — rename from their page",
                                update.petname,
                            )}
                        </div>
                        <button on:click=confirm_update>
                            {format!("update {}", update.petname)}
                        </button>
                        <button class="secondary" on:click=move |_| pending.set(None)>
                            "cancel"
                        </button>
                    }
                        .into_any()
                } else if let Some(offer) = adoption.get() {
                    // The confirm card for a new person (S9, S10), with the
                    // offer of their relays when we have none of our own. A
                    // taken name is settled first: answering it is the add.
                    if !offer.same_name.is_empty() {
                        let name = offer.name.clone().unwrap_or_default();
                        // With no relay of our own there is still theirs to
                        // take: ask them along the way.
                        let adopting = !offer.offers.is_empty();
                        let use_relay = RwSignal::new(adopting);
                        let choose = move |device_of: Option<String>| {
                            if use_relay.get_untracked() {
                                adopt_and_add(device_of);
                            } else {
                                add_without_adopting(device_of);
                            }
                        };
                        return view! {
                            <h3>{format!("add {name}?")}</h3>
                            {adopting
                                .then(|| {
                                    let relays = offer
                                        .offers
                                        .iter()
                                        .map(|relay| relay.label.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    view! {
                                        <label>
                                            <input
                                                type="checkbox"
                                                prop:checked=move || use_relay.get()
                                                on:change=move |ev| {
                                                    use_relay.set(event_target_checked(&ev))
                                                }
                                            />
                                            {format!(
                                                "use their relay too ({relays}) — you have none yet",
                                            )}
                                        </label>
                                    }
                                })}
                            <SameName name=name people=offer.same_name choose=choose />
                            <button class="secondary" on:click=move |_| adoption.set(None)>
                                "cancel"
                            </button>
                        }
                            .into_any();
                    }
                    let who = offer.name.clone().unwrap_or_else(|| "this person".into());
                    let adopting = !offer.offers.is_empty();
                    let relays = adopting
                        .then(|| {
                            view! {
                                <div>
                                    "you have no relay yet, so nobody can leave you a message. "
                                    {format!("{who} uses:")}
                                </div>
                                {offer
                                    .offers
                                    .iter()
                                    .map(|relay| {
                                        view! { <div class="dim">{relay.label.clone()}</div> }
                                    })
                                    .collect::<Vec<_>>()}
                                <div class="dim">
                                    "whoever runs a relay decides who gets a mailbox there."
                                </div>
                                <button on:click=move |_| adopt_and_add(None) disabled=move || asking.get()>
                                    {move || {
                                        if asking.get() {
                                            "asking…"
                                        } else {
                                            "add, and use their relay"
                                        }
                                    }}
                                </button>
                            }
                        });
                    view! {
                        <h3>{format!("add {who}?")}</h3>
                        {relays}
                        <button class:secondary=adopting on:click=move |_| add_without_adopting(None)>
                            {if adopting { "just add" } else { "add to my people" }}
                        </button>
                        <button class="secondary" on:click=move |_| adoption.set(None)>
                            "cancel"
                        </button>
                    }
                        .into_any()
                } else if adding.get() {
                    // Add-contact composer (scan / paste), off the "+".
                    view! {
                        <h3>"add contact"</h3>
                        <input
                            placeholder="your name for them (optional)"
                            prop:value=move || new_name.get()
                            on:input=move |ev| new_name.set(event_target_value(&ev))
                        />
                        <button on:click=scan>"scan QR"</button>
                        <textarea
                            rows="2"
                            placeholder="…or paste their code"
                            prop:value=move || paste.get()
                            on:input=move |ev| paste.set(event_target_value(&ev))
                        />
                        <button class="secondary" on:click=move |_| submit(paste.get_untracked(), false)>
                            "add from pasted text"
                        </button>
                        <button
                            class="secondary"
                            on:click=move |_| {
                                adding.set(false);
                                paste.set(String::new());
                                new_name.set(String::new());
                            }
                        >
                            "cancel"
                        </button>
                    }
                        .into_any()
                } else {
                    // The plain list + the deliberate "+" to add a contact.
                    view! {
                        <button on:click=move |_| adding.set(true)>"+ add contact"</button>
                        // Sibling offers (S6): "your phone added X — add
                        // them here too?" Accept is the only write.
                        {move || {
                            let pending = offers.get();
                            (!pending.is_empty())
                                .then(|| {
                                    view! {
                                        <div class="panel">
                                            {pending
                                                .into_iter()
                                                .map(|offer| {
                                                    let accept_key = offer.subject.clone();
                                                    let decline_key = offer.subject.clone();
                                                    let taken = !offer.same_name.is_empty();
                                                    let name = offer.petname.clone();
                                                    let choose_key = StoredValue::new(offer.subject.clone());
                                                    let choose = move |device_of: Option<String>| {
                                                        accept(choose_key.get_value(), device_of)
                                                    };
                                                    view! {
                                                        <div class="row">
                                                            <span class="dim">
                                                                {format!(
                                                                    "your {} added {} — add them here too?",
                                                                    offer.from,
                                                                    offer.petname,
                                                                )}
                                                            </span>
                                                            {if taken {
                                                                view! {
                                                                    <SameName
                                                                        name=name
                                                                        people=offer.same_name
                                                                        choose=choose
                                                                    />
                                                                }
                                                                    .into_any()
                                                            } else {
                                                                view! {
                                                                    <button on:click=move |_| accept(
                                                                        accept_key.clone(),
                                                                        None,
                                                                    )>"add"</button>
                                                                }
                                                                    .into_any()
                                                            }}
                                                            <button
                                                                class="secondary"
                                                                on:click=move |_| decline(decline_key.clone())
                                                            >
                                                                "dismiss"
                                                            </button>
                                                        </div>
                                                    }
                                                })
                                                .collect::<Vec<_>>()}
                                        </div>
                                    }
                                })
                        }}
                        {move || {
                            let mut contacts = state
                                .get()
                                .map(|state| state.contacts)
                                .unwrap_or_default();
                            // Alphabetical, guaranteed (S5) — same order as
                            // the picker.
                            contacts.sort_by(|a, b| {
                                a.petname.to_lowercase().cmp(&b.petname.to_lowercase())
                            });
                            if contacts.is_empty() {
                                view! {
                                    <div class="dim">
                                        "no contacts yet — tap + add contact to scan or paste a code"
                                    </div>
                                }
                                    .into_any()
                            } else {
                                contacts
                                    .into_iter()
                                    .map(|contact| {
                                        // The row opens by person id — the
                                        // stable handle; the label is display.
                                        let id = contact.id.clone();
                                        let avatar_key = contact.key.clone();
                                        let has_warning = !contact.disavowals.is_empty();
                                        // Their self-claim, dim, only when
                                        // it adds anything (S5).
                                        let self_name = contact
                                            .self_name
                                            .clone()
                                            .filter(|name| *name != contact.petname);
                                        view! {
                                            <div
                                                class="row"
                                                on:click=move |_| open_person(id.clone())
                                            >
                                                {move || {
                                                    contact_avatars
                                                        .with(|avatars| {
                                                            avatars
                                                                .get(&avatar_key)
                                                                .filter(|url| !url.is_empty())
                                                                .cloned()
                                                        })
                                                        .map(|url| view! { <img class="avatar" src=url /> })
                                                }}
                                                <crate::OnlineDot keys=contact.keys.clone() />
                                                <b>{contact.petname}</b>
                                                {contact
                                                    .hint
                                                    .map(|hint| view! { <span class="dim">{hint}</span> })}
                                                {(contact.members > 1)
                                                    .then(|| {
                                                        view! {
                                                            <span class="dim">
                                                                {format!("{} devices", contact.members)}
                                                            </span>
                                                        }
                                                    })}
                                                {has_warning
                                                    .then(|| view! { <span class="dim">"⚠"</span> })}
                                                {self_name
                                                    .map(|name| {
                                                        view! {
                                                            <div class="dim">
                                                                {format!("calls themselves {name}")}
                                                            </div>
                                                        }
                                                    })}
                                            </div>
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .into_any()
                            }
                        }}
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
                                <span>"point the camera at a zink QR"</span>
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
