//! The pages under a person's page.

use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use serde::de::IgnoredAny;
use zink_app_dto::{
    Conversation, DeviceCard, FriendLens, Key, PersonInfo, PersonPage, PersonRef, WhoIsReport,
};

use super::{ByKey, Loaded, PageTarget, Section, Shell, device_name};
use crate::chats::ConversationRow;
use crate::nav::View;
use crate::profile::{LinkRow, TopBar};
use crate::{image, invoke};

#[component]
pub(crate) fn SectionView(of: PageTarget, section: Section, shell: Shell) -> impl IntoView {
    let loaded = Loaded::new(of, shell);
    spawn_local(loaded.load());

    // The title names the person too, so the page stands on its own.
    let title = {
        let section = section.clone();
        move || {
            loaded.page.with(|page| match (&section, page) {
                (Section::Conversations, _) => "conversations".to_string(),
                (Section::Devices, _) => "devices".to_string(),
                (Section::Device(key), Some(page)) => page
                    .devices
                    .iter()
                    .find(|card| card.key == *key)
                    .map(device_name)
                    .unwrap_or_default(),
                (Section::Friends, Some(page)) if page.person.is_none() => {
                    "what friends say".to_string()
                }
                (Section::Friends, Some(_)) => "shared with friends".to_string(),
                (Section::More, _) => "more".to_string(),
                (Section::Device(_) | Section::Friends, None) => String::new(),
            })
        }
    };
    let whose = move || {
        loaded
            .page
            .with(|page| page.as_ref().map(|page| page.label.clone()))
            .unwrap_or_default()
    };

    view! {
        <main>
            <TopBar
                title=Signal::derive(title)
                subtitle=Signal::derive(whose)
                back=move || shell.back.run(())
            />
            {move || {
                loaded
                    .page
                    .get()
                    .map(|page| match &section {
                        Section::Conversations => {
                            view! { <Conversations page=page shell=shell /> }.into_any()
                        }
                        Section::Devices => {
                            view! { <Devices devices=page.devices loaded=loaded /> }.into_any()
                        }
                        Section::Device(key) => {
                            let is_contact = page.person.is_some();
                            page.devices
                                .into_iter()
                                .find(|card| card.key == *key)
                                .map(|card| {
                                    view! { <Device card=card is_contact=is_contact loaded=loaded /> }
                                })
                                .into_any()
                        }
                        Section::Friends => {
                            view! {
                                {page
                                    .person
                                    .is_some()
                                    .then(|| view! { <Told page=page.clone() loaded=loaded /> })}
                                <Heard page=page loaded=loaded />
                            }
                                .into_any()
                        }
                        Section::More => {
                            page.person
                                .map(|person| {
                                    view! { <More person=person name=page.label loaded=loaded /> }
                                })
                                .into_any()
                        }
                    })
            }}
        </main>
    }
}

// ── conversations ──

#[component]
fn Conversations(page: PersonPage, shell: Shell) -> impl IntoView {
    // `None` until read, so an empty list is not claimed too early.
    let list = RwSignal::new(None::<Vec<Conversation>>);
    let to = page.person.map(|person| PersonRef {
        id: person.id,
        label: page.label,
    });
    if let Some(PersonRef { id, .. }) = to.clone() {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args {
                id: String,
            }
            match invoke::invoke::<Vec<Conversation>>("person_conversations", &Args { id }).await {
                Ok(found) => list.set(Some(found)),
                Err(e) => shell.err.run((e,)),
            }
        });
    }
    let open_chat = move |id: String, label: String| shell.open.run((View::Chat { id, label },));
    view! {
        {move || {
            list.get()
                .map(|list| {
                    if list.is_empty() {
                        return view! { <div class="dim">"none yet"</div> }.into_any();
                    }
                    list.into_iter()
                        .map(|conversation| {
                            view! { <ConversationRow conversation=conversation open=open_chat /> }
                        })
                        .collect::<Vec<_>>()
                        .into_any()
                })
        }}
        {to
            .map(|to| {
                view! {
                    <button on:click=move |_| {
                        shell.open.run((View::Draft { to: vec![to.clone()] },))
                    }>"start a new conversation"</button>
                }
            })}
    }
}

// ── devices ──

#[component]
fn Devices(devices: Vec<DeviceCard>, loaded: Loaded) -> impl IntoView {
    devices
        .into_iter()
        .map(|card| {
            let name = device_name(&card);
            let detail = match card.disavowals.is_empty() {
                true => short(&card.key),
                false => format!("⚠ {}", short(&card.key)),
            };
            view! {
                <LinkRow
                    name=name
                    detail=detail
                    press=move || loaded.open_section(Section::Device(card.key.clone()))
                />
            }
        })
        .collect::<Vec<_>>()
}

/// A key as it is abbreviated everywhere.
fn short(key: &Key) -> String {
    format!("{}…", key.0.chars().take(8).collect::<String>())
}

/// One device: what it claims, what links it to the person, its key, where
/// its messages go, and for a contact's the acts on it.
#[component]
fn Device(card: DeviceCard, is_contact: bool, loaded: Loaded) -> impl IntoView {
    let key = card.key.0.clone();
    view! {
        {card
            .self_name
            .map(|name| {
                view! { <div class="dim">{format!("calls themself \u{201c}{name}\u{201d}")}</div> }
            })}
        {card
            .link
            .into_iter()
            .map(|line| view! { <div class="dim">{line}</div> })
            .collect::<Vec<_>>()}
        {card
            .disavowals
            .into_iter()
            .map(|line| view! { <div class="wild">{line}</div> })
            .collect::<Vec<_>>()}
        <h3>"fingerprint"</h3>
        <div class="dim" id="record-text">{key.clone()}</div>
        // That device's relays: they bind to the publishing device
        // (SPEC §3.6) — never a person-level list.
        <h3>"relays"</h3>
        <div class="dim">{card.relay_source}</div>
        {card
            .relays
            .into_iter()
            .map(|relay| {
                view! {
                    <div class="dim" id="record-text">{relay.spec}</div>
                    {relay.owed.map(|line| view! { <div class="dim">{line}</div> })}
                }
            })
            .collect::<Vec<_>>()}
        {is_contact
            .then(|| {
                view! {
                    <RelayOverride key=key.clone() overridden=card.relay_override loaded=loaded />
                    <NotThem key=key can_split=card.can_split loaded=loaded />
                }
            })}
    }
}

/// My own relays for a device (R5) — the escape hatch when its record is
/// stale and a rescan isn't at hand.
#[component]
fn RelayOverride(key: String, overridden: bool, loaded: Loaded) -> impl IntoView {
    #[derive(Serialize)]
    struct Args {
        key: String,
        relays: Vec<String>,
    }
    let typed = RwSignal::new(String::new());
    let key = StoredValue::new(key);
    let set = move |_| {
        let relays: Vec<String> = typed
            .get_untracked()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if relays.is_empty() {
            return;
        }
        let args = Args {
            key: key.get_value(),
            relays,
        };
        let done = "override set — your relays win until you clear them or rescan";
        loaded.act("set_relay_override", args, done.to_string());
    };
    let clear = move |_| {
        let args = Args {
            key: key.get_value(),
            relays: Vec::new(),
        };
        let done = "override cleared — their record is back in use";
        loaded.act("set_relay_override", args, done.to_string());
    };
    view! {
        <textarea
            rows="2"
            placeholder="override: paste relay spec(s) or a ZINK-RELAY code"
            prop:value=move || typed.get()
            on:input=move |ev| typed.set(event_target_value(&ev))
        />
        <button class="secondary" on:click=set>
            "override this device's relays"
        </button>
        {overridden
            .then(|| {
                view! {
                    <button class="secondary" on:click=clear>
                        "clear override — use their record"
                    </button>
                }
            })}
    }
}

/// Two ways a device can stop being theirs: grouped here by mistake (mine
/// to undo, told to nobody), or no longer in their hands (published).
#[component]
fn NotThem(key: String, can_split: bool, loaded: Loaded) -> impl IntoView {
    let shell = loaded.shell;
    let key = StoredValue::new(key);
    let split = move |_| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args {
                member: String,
            }
            let args = Args {
                member: key.get_value(),
            };
            match invoke::invoke::<String>("split_person", &args).await {
                Ok(label) => {
                    shell.reload.run(());
                    shell
                        .ok
                        .run((format!("{label} is their own person again"),));
                    // This page's device is no longer on this person.
                    shell.back.run(());
                }
                Err(e) => shell.err.run((e,)),
            }
        });
    };
    let repudiate = move || {
        let args = ByKey {
            key: key.get_value(),
        };
        let done = "marked compromised — published in your record; contacts learn it from \
                    their next pull";
        loaded.act("repudiate_key", args, done.to_string());
    };
    view! {
        <h3>"not theirs?"</h3>
        {can_split
            .then(|| {
                view! {
                    <button class="secondary" on:click=split>
                        "not the same person — split this device out"
                    </button>
                }
            })}
        <ConfirmButton
            label="this key isn't them anymore"
            confirm="⚠ confirm — this key isn't them"
            act=repudiate
        />
    }
}

/// A destructive act: the first tap arms it, the second does it.
/// Armed-forever is a footgun (S4), so an untouched confirm disarms itself.
#[component]
fn ConfirmButton(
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

// ── friends ──

/// What I tell friends who ask me about them. Each is published by its
/// tick, so each names exactly what is shared.
#[component]
fn Told(page: PersonPage, loaded: Loaded) -> impl IntoView {
    let several = page.devices.len() > 1;
    let name = page.label;
    let photo_key = page.avatar_key.0;
    let shares_photo = page.shares_my_avatar;
    view! {
        <h3>"what you share"</h3>
        <div class="dim">"friends who ask you about them get what you tick"</div>
        // Per device: a vouch is a claim about one key (D4a). What travels
        // is my name for the person, never the entry's.
        {page
            .devices
            .into_iter()
            .map(|card| {
                let label = match several {
                    true => format!("the name \u{201c}{name}\u{201d}, for {}", device_name(&card)),
                    false => format!("the name \u{201c}{name}\u{201d}"),
                };
                let key = card.key.0;
                view! {
                    <Tick
                        label=label
                        ticked=card.vouched
                        change=move |on: bool| {
                            let args = ByKey { key: key.clone() };
                            match on {
                                true => loaded.act("vouch", args, "sharing the name".to_string()),
                                false => {
                                    loaded.act("unvouch", args, "no longer sharing it".to_string())
                                }
                            }
                        }
                    />
                }
            })
            .collect::<Vec<_>>()}
        // Only a photo I chose is mine to share (S5).
        {page
            .has_local_avatar
            .then(|| {
                view! {
                    <Tick
                        label="your photo of them".to_string()
                        ticked=shares_photo
                        change=move |on: bool| {
                            let args = ByKey { key: photo_key.clone() };
                            match on {
                                true => {
                                    loaded.act("share_avatar", args, "sharing the photo".to_string())
                                }
                                false => {
                                    loaded
                                        .act(
                                            "unshare_avatar",
                                            args,
                                            "no longer sharing it".to_string(),
                                        )
                                }
                            }
                        }
                    />
                }
            })}
    }
}

#[component]
fn Tick(label: String, ticked: bool, change: impl Fn(bool) + Send + 'static) -> impl IntoView {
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

/// What each friend tells me: what they chose to share, never their
/// private petname (web-of-trust.md §6). Display only — none of it changes
/// who anyone is to me.
#[component]
fn Heard(page: PersonPage, loaded: Loaded) -> impl IntoView {
    let shell = loaded.shell;
    let keys: Vec<Key> = page.devices.iter().map(|card| card.key.clone()).collect();
    let keys = StoredValue::new(keys);

    // Friends' shared photos (S5), fetched per friend.
    let photos = RwSignal::new(HashMap::<Key, String>::new());
    for friend in &page.friends {
        let (Some(subject), friend) = (friend.avatar_of.clone(), friend.key.clone()) else {
            continue;
        };
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                subject: &'a str,
                friend: &'a str,
            }
            let args = Args {
                subject: subject.as_str(),
                friend: friend.as_str(),
            };
            if let Ok(Some(b64)) = invoke::invoke::<Option<String>>("friend_avatar", &args).await {
                // The page may be gone by now, and its signals with it.
                let _ = photos.try_update(|photos| photos.insert(friend, image::data_url(&b64)));
            }
        });
    }

    // The per-friend scoped ask (S3): dials exactly this friend — they
    // learn you asked; nobody else does.
    let ask = move |friend: Key, name: String| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                keys: Vec<Key>,
                friend: &'a str,
            }
            let args = Args {
                keys: keys.get_value(),
                friend: friend.as_str(),
            };
            match invoke::invoke::<WhoIsReport>("ask_friend", &args).await {
                Ok(report) if report.asked == 0 => {
                    return shell
                        .err
                        .run((format!("{name} is not reachable right now"),));
                }
                Ok(report) if report.answers == 0 => {
                    shell.ok.run((format!("asked {name} — no record served"),))
                }
                Ok(_) => shell
                    .ok
                    .run((format!("asked {name} — fresh answer applied"),)),
                Err(e) => return shell.err.run((e,)),
            }
            loaded.load().await;
        });
    };

    let none = page.friends.is_empty();
    view! {
        <h3>"what friends tell you"</h3>
        {if none {
            view! {
                <div class="dim">"no friend has told you anything about them yet"</div>
            }
        } else {
            view! {
                <div class="dim">"asking a friend dials only them — they'll know you asked"</div>
            }
        }}
        {page
            .friends
            .into_iter()
            .map(|friend| {
                let FriendLens { petname, key, vouched_name, held, .. } = friend;
                let photo_of = key.clone();
                let ask_name = petname.clone();
                view! {
                    <div class="row">
                        {move || {
                            photos
                                .with(|photos| photos.get(&photo_of).cloned())
                                .map(|url| view! { <img class="avatar" src=url alt="" /> })
                        }}
                        <b>{petname}</b>
                        <span class="dim">
                            {vouched_name
                                .map(|name| format!("calls them \u{201c}{name}\u{201d}"))
                                .unwrap_or_else(|| "hasn't vouched a name".to_string())}
                        </span>
                        <button
                            class="secondary"
                            on:click=move |_| ask(key.clone(), ask_name.clone())
                        >
                            "ask again"
                        </button>
                    </div>
                    {held
                        .into_iter()
                        .map(|line| view! { <div class="dim">{line}</div> })
                        .collect::<Vec<_>>()}
                }
            })
            .collect::<Vec<_>>()}
    }
}

// ── more ──

#[component]
fn More(person: PersonInfo, name: String, loaded: Loaded) -> impl IntoView {
    let shell = loaded.shell;
    let PersonInfo {
        id,
        merge_candidates,
    } = person;
    let id = StoredValue::new(id);
    let candidates = StoredValue::new(merge_candidates.clone());
    let picked = RwSignal::new(String::new());

    // The explicit clustering act (S2): evidence only ever offers; this is
    // the accept. The picker's value is the person id; its label is only
    // what the human saw.
    let merge = move |_| {
        #[derive(Serialize)]
        struct Args {
            into: String,
            from: String,
        }
        let from = picked.get_untracked();
        let Some(PersonRef { label, .. }) =
            candidates.with_value(|people| people.iter().find(|person| person.id == from).cloned())
        else {
            return;
        };
        let done = format!("{label} is now a device of {name}");
        let args = Args {
            into: id.get_value(),
            from,
        };
        loaded.act("merge_persons", args, done);
    };
    let delete = move || {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args {
                id: String,
            }
            let args = Args { id: id.get_value() };
            match invoke::invoke::<IgnoredAny>("delete_person", &args).await {
                Ok(_) => {
                    shell
                        .ok
                        .run(("deleted — your chats with them stay".to_string(),));
                    // Past their page, which has nothing left to show.
                    shell.open.run((View::People,));
                }
                Err(e) => shell.err.run((e,)),
            }
        });
    };

    view! {
        {(!merge_candidates.is_empty())
            .then(|| {
                view! {
                    <h3>"same person as…"</h3>
                    <div class="dim">"moves another contact's devices into this one"</div>
                    <select on:change=move |ev| picked.set(event_target_value(&ev))>
                        <option value="">"choose…"</option>
                        {merge_candidates
                            .into_iter()
                            .map(|PersonRef { id, label }| {
                                view! { <option value=id>{label}</option> }
                            })
                            .collect::<Vec<_>>()}
                    </select>
                    <button
                        class="secondary"
                        disabled=move || picked.with(String::is_empty)
                        on:click=merge
                    >
                        "merge"
                    </button>
                }
            })}
        <h3>"delete"</h3>
        <div class="dim">"your chats stay, and they can still write to you"</div>
        <ConfirmButton
            label="delete contact"
            confirm="⚠ confirm — delete them from this device"
            act=delete
        />
    }
}
