use std::collections::{BTreeSet, HashMap};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{AppState, ConversationMembers, Key, Message, OutgoingImage, UnknownMember};

use crate::icons::{self, Glyph, IconButton};
use crate::picker::{PeoplePicker, picked};
use crate::reactions::{Chips, ReactionSheet, Switch, descend};
use crate::{avatar_data_url, image, invoke};

/// Fetch one blob of a stored message as a display-ready data URL.
async fn blob_data_url(conversation: &str, message: &str, hash: &str) -> Result<String, String> {
    #[derive(Serialize)]
    struct Args<'a> {
        conversation: &'a str,
        message: &'a str,
        hash: &'a str,
    }
    let args = Args {
        conversation,
        message,
        hash,
    };
    let b64 = invoke::invoke::<String>("fetch_blob", &args).await?;
    Ok(image::data_url(&b64))
}

/// One thumbnail's place in the chat: fetching, ready to show, or not
/// fetchable right now.
#[derive(Clone, PartialEq)]
enum Thumb {
    Loading,
    Ready(String),
    Unavailable,
}

/// The pauses before each re-ask when a thumbnail's bytes are not there —
/// short, because the sender's ordering (project 10 S1) makes a miss the
/// exception: a relay that evicted, a sender whose push is still owed.
const THUMB_RETRY_DELAYS: [std::time::Duration; 2] = [
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(6),
];

/// Fetch one thumbnail into `thumbs`. A miss is a **state, not an error**
/// (project 10 S2): it re-asks on the backoff above, then settles as
/// `Unavailable` — which the list renders as a tap-to-retry, and which the
/// next messages reload re-asks on its own. Never a toast: there is nothing
/// to substantiate beyond "not here yet".
fn load_thumb(
    conversation: StoredValue<String>,
    thumbs: RwSignal<HashMap<String, Thumb>>,
    message_id: String,
    hash: String,
    attempt: usize,
) {
    thumbs.update(|thumbs| {
        thumbs.insert(hash.clone(), Thumb::Loading);
    });
    spawn_local(async move {
        match blob_data_url(&conversation.get_value(), &message_id, &hash).await {
            Ok(url) => thumbs.update(|thumbs| {
                thumbs.insert(hash, Thumb::Ready(url));
            }),
            Err(_) => match THUMB_RETRY_DELAYS.get(attempt) {
                Some(delay) => set_timeout(
                    move || load_thumb(conversation, thumbs, message_id, hash, attempt + 1),
                    *delay,
                ),
                None => thumbs.update(|thumbs| {
                    thumbs.insert(hash, Thumb::Unavailable);
                }),
            },
        }
    });
}

/// One conversation: linearized messages (text + image thumbnails, tap for
/// full-res) plus a reply box with an optional image attachment.
#[component]
pub(crate) fn ChatView(
    id: String,
    label: String,
    messages: RwSignal<Vec<Message>>,
    state: RwSignal<Option<AppState>>,
    drafts: RwSignal<HashMap<String, String>>,
    reload_messages: impl Fn(String) + Copy + Send + 'static,
    open_key: impl Fn(Key) + Copy + Send + 'static,
    back: impl Fn() + Copy + Send + 'static,
    ok: impl Fn(&str) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let conversation = StoredValue::new(id);
    // The half-typed reply survives leaving the chat (S4, U8): the text
    // lives in the App-owned drafts map, keyed by conversation.
    let draft = RwSignal::new(drafts.with_untracked(|drafts| {
        drafts
            .get(&conversation.get_value())
            .cloned()
            .unwrap_or_default()
    }));
    Effect::new(move |_| {
        let text = draft.get();
        drafts.update(|drafts| {
            drafts.insert(conversation.get_value(), text);
        });
    });
    let attachment = RwSignal::new(None::<(OutgoingImage, String)>);
    // hash → thumbnail state (see `Thumb`).
    let thumbs = RwSignal::new(HashMap::<String, Thumb>::new());
    // Full-res overlay: `Some("")` = loading, `Some(url)` = showing.
    let viewer = RwSignal::new(None::<String>);
    // Optional "show concurrency" affordance (U8): the causal-DAG cues
    // (crossed / merged, tenet 7) are advanced honesty data — hidden by
    // default, revealed on demand.
    let show_concurrency = RwSignal::new(false);
    // The live header label + members panel (S2): membership is heads-based
    // (groups.md §2) and moves with the DAG, so both re-derive on every
    // messages change — the open-time `label` is just the first paint.
    let title = RwSignal::new(label);
    let members = RwSignal::new(None::<ConversationMembers>);
    let members_open = RwSignal::new(false);
    let adding = RwSignal::new(false);
    let picks = RwSignal::new(BTreeSet::<String>::new());
    let contacts =
        Signal::derive(move || state.get().map(|state| state.contacts).unwrap_or_default());
    let member_persons = Signal::derive(move || {
        members
            .get()
            .map(|members| members.persons)
            .unwrap_or_default()
    });
    let load_members = move || {
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: &'a str,
            }
            let args = Args { conversation: &id };
            if let Ok(loaded) =
                invoke::invoke::<ConversationMembers>("conversation_members", &args).await
            {
                title.set(loaded.label.clone());
                members.set(Some(loaded));
            }
        });
    };
    // My name for this conversation (S6): prefilled when the panel opens —
    // not on every members reload, which would clobber typing (the S4
    // lesson).
    let name_field = RwSignal::new(String::new());
    let save_name = move |_| {
        let name = name_field.get_untracked();
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: &'a str,
                name: &'a str,
            }
            let args = Args {
                conversation: &id,
                name: &name,
            };
            match invoke::invoke::<serde::de::IgnoredAny>("name_conversation", &args).await {
                Ok(_) => {
                    ok(if name.trim().is_empty() {
                        "name cleared — back to the people list"
                    } else {
                        "named — only you see it"
                    });
                    load_members(); // the header re-derives
                }
                Err(e) => err(e),
            }
        });
    };

    // Scroll pinning (S3): the list opens at the bottom and follows
    // arrivals while the reader is there; a reader who scrolled up is
    // never yanked. `pinned` is where the reader was *before* an update,
    // kept current by the scroll handler.
    let list_ref = NodeRef::<leptos::html::Div>::new();
    let pinned = StoredValue::new(true);
    let on_scroll = move |_| {
        if let Some(list) = list_ref.get_untracked() {
            let slack = list.scroll_height() - list.scroll_top() - list.client_height();
            pinned.set_value(slack < 60);
        }
    };
    let follow = move || {
        // The chat may have been left by the time a frame or image is ready.
        if pinned.try_get_value() != Some(true) {
            return;
        }
        if let Some(list) = list_ref.try_get_untracked().flatten() {
            list.set_scroll_top(list.scroll_height());
        }
    };
    Effect::new(move |_| {
        messages.track();
        thumbs.track(); // a late thumbnail grows the list under the reader
        // After the frame paints the new rows — the effect can run first.
        request_animation_frame(follow);
    });
    // A keyboard coming up takes its room from the end of the list.
    let resized = window_event_listener(leptos::ev::resize, move |_| follow());
    on_cleanup(move || resized.remove());

    // Fetch (cache-backed) every visible thumbnail not yet loaded — and
    // re-ask for the ones unavailable last time: a reload means something
    // arrived, which is exactly when a late blob is likeliest to be there.
    Effect::new(move |_| {
        for message in messages.get() {
            for blob in message.blobs.iter().filter(|blob| blob.kind == "thumbnail") {
                let settled = thumbs.with_untracked(|thumbs| {
                    matches!(
                        thumbs.get(&blob.hash),
                        Some(Thumb::Loading | Thumb::Ready(_))
                    )
                });
                if settled {
                    continue;
                }
                load_thumb(
                    conversation,
                    thumbs,
                    message.id.clone(),
                    blob.hash.clone(),
                    0,
                );
            }
        }
    });

    // Reactions (project 17): where the open sheet stands — a message's id,
    // then the ids of reactions followed down from it — and the one act:
    // add mine, or take it back. A reaction to a message shows in the chat,
    // so the sheet closes; one to a reaction shows only in the sheet.
    let reacting = RwSignal::new(Vec::<String>::new());
    let react = move |message: String, emoji: String, remove: bool| {
        reacting.update(|path| {
            if path.len() <= 1 {
                path.clear();
            }
        });
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: &'a str,
                message: &'a str,
                emoji: &'a str,
                remove: bool,
            }
            let args = Args {
                conversation: &id,
                message: &message,
                emoji: &emoji,
                remove,
            };
            match invoke::invoke::<serde::de::IgnoredAny>("react", &args).await {
                Ok(_) => reload_messages(id),
                Err(e) => err(e),
            }
        });
    };

    let open_full = move |message_id: String, hash: String| {
        viewer.set(Some(String::new())); // loading
        spawn_local(async move {
            let conversation = conversation.get_value();
            match blob_data_url(&conversation, &message_id, &hash).await {
                Ok(url) => viewer.set(Some(url)),
                Err(e) => {
                    // An explicit tap earns a reply — an honest one: not
                    // here *yet*, not broken.
                    viewer.set(None);
                    err(format!("full image not available yet — {e}"));
                }
            }
        });
    };

    // Sender avatars (D1d), lazily fetched per key; present-but-empty
    // marks in-flight or none (both render nothing).
    let avatars = RwSignal::new(HashMap::<Key, String>::new());
    Effect::new(move |_| {
        for message in messages.get() {
            if message.mine {
                continue;
            }
            let key = message.sender_key.clone();
            if avatars.with_untracked(|avatars| avatars.contains_key(&key)) {
                continue;
            }
            avatars.update(|avatars| {
                avatars.insert(key.clone(), String::new());
            });
            spawn_local(async move {
                if let Ok(Some(url)) = avatar_data_url(key.as_str()).await {
                    avatars.update(|avatars| {
                        avatars.insert(key, url);
                    });
                }
            });
        }
    });

    // Unknown members — the "wild key appeared" surface (D2c, groups.md
    // §5): loaded from membership (covers added-but-silent members, which
    // per-message sender fields would miss), refreshed whenever the
    // messages change. Since S4 each row just links to the person page,
    // which owns the acts (who-is, ignore, add) and the evidence.
    let unknowns = RwSignal::new(Vec::<UnknownMember>::new());
    let load_unknowns = move || {
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: &'a str,
            }
            let args = Args { conversation: &id };
            if let Ok(list) = invoke::invoke::<Vec<UnknownMember>>("unknown_members", &args).await {
                unknowns.set(list);
            }
        });
    };
    Effect::new(move |_| {
        messages.track();
        load_unknowns();
        load_members();
    });

    // Add people to this conversation (D2c): one message with the grown
    // recipient set is the whole mechanism — the signed recipients list
    // announces the membership change, however many joined at once.
    let add_inflight = RwSignal::new(false);
    let add_members = move |_| {
        if add_inflight.get_untracked() {
            return;
        }
        let people = picks.with_untracked(|picks| picked(&contacts.get_untracked(), picks));
        if people.is_empty() {
            return;
        }
        add_inflight.set(true);
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: Option<&'a str>,
                add: Option<Vec<String>>,
                text: &'a str,
            }
            let (ids, labels): (Vec<String>, Vec<String>) = people
                .into_iter()
                .map(|person| (person.id, person.label))
                .unzip();
            let listed = labels.join(", ");
            let args = Args {
                conversation: Some(&id),
                add: Some(ids),
                text: "",
            };
            let result = invoke::invoke::<String>("send_message", &args).await;
            add_inflight.set(false);
            match result {
                Ok(_) => {
                    picks.update(|picks| picks.clear());
                    adding.set(false);
                    ok(&format!("added {listed} to the conversation"));
                    reload_messages(id); // membership moved → members re-derive
                }
                Err(e) => err(e),
            }
        });
    };

    // Introduce-now (D3c sugar, D3e button): an empty-body message whose
    // signed recipients announce this device's siblings to everyone here.
    // Optional — the next organic message would do the same.
    let introduce = move |_| {
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: &'a str,
            }
            let args = Args { conversation: &id };
            match invoke::invoke::<serde::de::IgnoredAny>("introduce_devices", &args).await {
                Ok(_) => {
                    ok("your devices were introduced to this conversation");
                    reload_messages(id);
                }
                Err(e) => err(e),
            }
        });
    };

    // In flight → the button disables and re-taps drop (S4): staging is
    // fast but not instant, and a double-tap must not send twice.
    let sending = RwSignal::new(false);
    let send = move || {
        if sending.get_untracked() {
            return;
        }
        let body = draft.get_untracked();
        let image = attachment.get_untracked().map(|(image, _)| image);
        if body.trim().is_empty() && image.is_none() {
            return;
        }
        sending.set(true);
        let id = conversation.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: Option<&'a str>,
                to: Option<&'a str>,
                text: &'a str,
                image: Option<OutgoingImage>,
            }
            let args = Args {
                conversation: Some(&id),
                to: None,
                text: &body,
                image,
            };
            let result = invoke::invoke::<String>("send_message", &args).await;
            sending.set(false);
            match result {
                Ok(_) => {
                    draft.set(String::new());
                    attachment.set(None);
                    reload_messages(id);
                }
                Err(e) => err(e),
            }
        });
    };

    view! {
        <main>
            <div class="top-bar">
            <IconButton icon=icons::BACK name="back" press=back />
            // The tappable header (S2): title re-derived from membership,
            // the panel one tap away.
            <h3
                class="tappable"
                on:click=move |_| {
                    members_open.update(|open| *open = !*open);
                    if members_open.get_untracked() {
                        name_field
                            .set(
                                members
                                    .get_untracked()
                                    .and_then(|members| members.local_name)
                                    .unwrap_or_default(),
                            );
                    }
                }
            >
                // Anyone else here online: the panel's rows say who.
                {move || {
                    let keys = members
                        .get()
                        .map(|members| {
                            members.members.into_iter().filter_map(|row| row.key).collect()
                        })
                        .unwrap_or_default();
                    view! { <crate::OnlineDot keys=keys /> }
                }}
                {move || title.get()}
                " "
                <span class="dim">
                    {move || if members_open.get() { "▴" } else { "▾" }}
                </span>
            </h3>
            </div>
            {move || {
                members_open
                    .get()
                    .then(|| {
                        view! {
                            <div class="panel">
                                <div class="dim">"members"</div>
                                {move || {
                                    members
                                        .get()
                                        .map(|members| {
                                            members
                                                .members
                                                .into_iter()
                                                .map(|member| {
                                                    // Every identifier navigates (S4);
                                                    // "you" is an own cluster, not one
                                                    // identifier — Me is its page.
                                                    match member.key {
                                                        Some(key) => view! {
                                                            <div class="row">
                                                                <crate::OnlineDot keys=vec![key.clone()] />
                                                                <b
                                                                    class="tappable"
                                                                    on:click=move |_| open_key(key.clone())
                                                                >
                                                                    {member.label}
                                                                </b>
                                                            </div>
                                                        }
                                                            .into_any(),
                                                        None => view! {
                                                            <div class="row">
                                                                <b>{member.label}</b>
                                                            </div>
                                                        }
                                                            .into_any(),
                                                    }
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                }}
                                {move || {
                                    if adding.get() {
                                        view! {
                                            <PeoplePicker
                                                contacts=contacts
                                                selected=picks
                                                exclude=member_persons
                                            />
                                            <div class="picks">
                                                <button
                                                    disabled=move || {
                                                        add_inflight.get()
                                                            || picks.with(|picks| picks.is_empty())
                                                    }
                                                    on:click=add_members
                                                >
                                                    "add"
                                                </button>
                                                <button
                                                    class="secondary"
                                                    on:click=move |_| {
                                                        adding.set(false);
                                                        picks.update(|picks| picks.clear());
                                                    }
                                                >
                                                    "cancel"
                                                </button>
                                            </div>
                                        }
                                            .into_any()
                                    } else {
                                        view! {
                                            <button
                                                class="secondary"
                                                on:click=move |_| adding.set(true)
                                            >
                                                "+ add people"
                                            </button>
                                        }
                                            .into_any()
                                    }
                                }}
                                // My name for this chat (S6) — local lens,
                                // never transmitted; blank falls back to
                                // the people list.
                                <div class="dim">
                                    "your name for this chat (only you see it)"
                                </div>
                                <input
                                    placeholder="name this chat"
                                    prop:value=move || name_field.get()
                                    on:input=move |ev| name_field.set(event_target_value(&ev))
                                />
                                <div class="picks">
                                    <button class="secondary" on:click=save_name>
                                        "save name"
                                    </button>
                                </div>
                                // Advanced, rare affordances — one tap away
                                // instead of always-on (S2).
                                {move || {
                                    state
                                        .get()
                                        .map(|state| !state.devices.is_empty())
                                        .unwrap_or(false)
                                        .then(|| {
                                            view! {
                                                <button class="secondary" on:click=introduce>
                                                    "introduce my devices"
                                                </button>
                                            }
                                        })
                                }}
                                <button
                                    class="secondary"
                                    on:click=move |_| show_concurrency.update(|on| *on = !*on)
                                >
                                    {move || {
                                        if show_concurrency.get() {
                                            "hide when messages crossed"
                                        } else {
                                            "show when messages crossed"
                                        }
                                    }}
                                </button>
                            </div>
                        }
                    })
            }}
            // The wild-key surface, shrunk to a link (S4): the person page
            // owns the acts (who-is, ignore, add) and the evidence; this
            // row only surfaces the key and navigates.
            {move || {
                let list = unknowns.get();
                (!list.is_empty())
                    .then(|| {
                        view! {
                            <div class="panel">
                                {list
                                    .into_iter()
                                    .map(|member| {
                                        let short = member.key.0.chars().take(8).collect::<String>();
                                        let key = member.key;
                                        view! {
                                            <div class="row">
                                                {if member.dismissed {
                                                    view! {
                                                        <span class="dim">{format!("{short}… (ignored)")}</span>
                                                    }
                                                        .into_any()
                                                } else {
                                                    view! {
                                                        <b>{format!("a wild key appeared: {short}…")}</b>
                                                    }
                                                        .into_any()
                                                }}
                                                <button
                                                    class="secondary"
                                                    on:click=move |_| open_key(key.clone())
                                                >
                                                    "who is this?"
                                                </button>
                                            </div>
                                        }
                                    })
                                    .collect::<Vec<_>>()}
                            </div>
                        }
                    })
            }}
            <div class="messages" node_ref=list_ref on:scroll=on_scroll>
                {move || {
                    // Day separators (S3): one dim line whenever the local
                    // calendar day changes between consecutive messages.
                    let mut last_day = None;
                    messages
                        .get()
                        .into_iter()
                        .map(move |message| {
                            let day = day_of(message.timestamp_ms);
                            let separator = (last_day != Some(day))
                                .then(|| day_label(message.timestamp_ms));
                            last_day = Some(day);
                            let class = if message.mine { "msg mine" } else { "msg" };
                            let body = message.text.clone().filter(|text| !text.is_empty());
                            let unopenable = message.text.is_none();
                            let full_hash = message
                                .blobs
                                .iter()
                                .find(|blob| blob.kind == "full")
                                .map(|blob| blob.hash.clone());
                            let images = message
                                .blobs
                                .iter()
                                .filter(|blob| blob.kind == "thumbnail")
                                .map(|blob| {
                                    let hash = blob.hash.clone();
                                    // Tap: full-res if the message has one, else the thumbnail itself.
                                    let target = full_hash.clone().unwrap_or_else(|| hash.clone());
                                    let message_id = message.id.clone();
                                    view! {
                                        {move || {
                                            let thumb = thumbs.with(|thumbs| thumbs.get(&hash).cloned());
                                            let (target, message_id) = (target.clone(), message_id.clone());
                                            match thumb {
                                                Some(Thumb::Ready(url)) => view! {
                                                    <img
                                                        class="thumb"
                                                        src=url
                                                        on:load=move |_| follow()
                                                        on:click=move |_| open_full(
                                                            message_id.clone(),
                                                            target.clone(),
                                                        )
                                                    />
                                                }
                                                    .into_any(),
                                                // Honest, not alarming: the bytes are not
                                                // here *yet* — a tap asks again now.
                                                Some(Thumb::Unavailable) => {
                                                    let hash = hash.clone();
                                                    view! {
                                                        <button
                                                            class="secondary thumb-missing"
                                                            on:click=move |_| load_thumb(
                                                                conversation,
                                                                thumbs,
                                                                message_id.clone(),
                                                                hash.clone(),
                                                                0,
                                                            )
                                                        >
                                                            "📎 image not available yet · tap to retry"
                                                        </button>
                                                    }
                                                        .into_any()
                                                }
                                                _ => view! { <span class="dim">"📎 loading…"</span> }
                                                    .into_any(),
                                            }
                                        }}
                                    }
                                })
                                .collect::<Vec<_>>();
                            // Honest send states (R3): our-deposit facts,
                            // never claims about their receipt. "sending…"
                            // only while young; a long-owed debt says so.
                            let pending = if message.undelivered {
                                " · undelivered — no relay took it in 30 days"
                            } else if message.stuck {
                                "" // its own cue below, with the tap-through
                            } else if message.pending {
                                " · sending…"
                            } else {
                                ""
                            };
                            // The stuck cue's tap target (R3), resolved
                            // from membership (S4): rows are one per person,
                            // so a single non-own row is one person, and
                            // their page holds the repair actions. A mixed group
                            // stays plain text; so does a locally-named
                            // chat, which the old label-match broke on.
                            let stuck_key = (message.stuck && !message.undelivered).then(|| {
                                members.with_untracked(|members| {
                                    members.as_ref().and_then(|panel| {
                                        let mut rows =
                                            panel.members.iter().filter(|row| row.key.is_some());
                                        let first = rows.next()?;
                                        match rows.next() {
                                            None => first.key.clone(),
                                            Some(_) => None,
                                        }
                                    })
                                })
                            });
                            // Delivery confirmation (De7): their device said
                            // it stored this. **Positive-only** (tenet 7) —
                            // nothing is rendered when empty, because an
                            // absent confirmation is not a failed delivery
                            // and must never be dressed as one. No greyed
                            // tick; "sending…" stays the only negative cue.
                            let confirmed = if message.confirmed.is_empty() {
                                String::new()
                            } else {
                                format!(" · ✓ delivered to {}", message.confirmed.join(", "))
                            };
                            // Concurrency cues (D4d, tenet 7): real causal
                            // data, but advanced — shown only when the reader
                            // opts in via the header toggle.
                            let concurrency = if show_concurrency.get() {
                                let mut cues = String::new();
                                if message.crossed {
                                    cues.push_str(" · ⇄ crossed in flight");
                                }
                                if message.merged {
                                    cues.push_str(" · ⋈ merged branches");
                                }
                                cues
                            } else {
                                String::new()
                            };
                            let reactions = message.reactions.clone();
                            let (sheet_id, chips_id) = (message.id.clone(), message.id.clone());
                            let avatar_key = (!message.mine).then(|| message.sender_key.clone());
                            let deltas: Vec<String> = message
                                .joined
                                .iter()
                                .map(|name| format!("+ {name}"))
                                .chain(message.left.iter().map(|name| format!("− {name}")))
                                .collect();
                            view! {
                                {separator
                                    .map(|label| view! { <div class="day">{label}</div> })}
                                <div class=class>
                                    {avatar_key
                                        .map(|key| {
                                            view! {
                                                {move || {
                                                    avatars
                                                        .with(|avatars| {
                                                            avatars.get(&key).filter(|url| !url.is_empty()).cloned()
                                                        })
                                                        .map(|url| view! { <img class="avatar" src=url /> })
                                                }}
                                            }
                                        })}
                                    <span class="dim">
                                        // The sender line navigates (S4);
                                        // own messages say "you" — a
                                        // cluster, not one identifier.
                                        {if message.mine {
                                            view! { <span>{message.sender}</span> }.into_any()
                                        } else {
                                            let key = message.sender_key.clone();
                                            view! {
                                                <span
                                                    class="tappable"
                                                    on:click=move |_| open_key(key.clone())
                                                >
                                                    {message.sender}
                                                </span>
                                            }
                                                .into_any()
                                        }}
                                        " · " {time_of(message.timestamp_ms)}
                                        {pending} {confirmed} {concurrency}
                                        {stuck_key.map(|target| match target {
                                            Some(key) => view! {
                                                <span on:click=move |_| open_key(
                                                    key.clone(),
                                                )>
                                                    " · ⚠ can't reach their relay — tap to check their page"
                                                </span>
                                            }
                                                .into_any(),
                                            None => view! {
                                                <span>" · ⚠ can't reach their relay — still trying"</span>
                                            }
                                                .into_any(),
                                        })}
                                        <button
                                            class="react-button"
                                            title="react"
                                            aria-label="react"
                                            on:click=move |_| reacting.set(vec![sheet_id.clone()])
                                        >
                                            <Glyph icon=icons::REACT />
                                        </button>
                                    </span>
                                    {(!deltas.is_empty())
                                        .then(|| view! { <div class="dim">{deltas.join(" · ")}</div> })}
                                    {images}
                                    {body.map(|text| view! { <div>{text}</div> })}
                                    {unopenable
                                        .then(|| view! { <div class="dim">"🔒 can't read this yet"</div> })}
                                    <Chips
                                        reactions=reactions
                                        toggle=move |emoji, remove| react(chips_id.clone(), emoji, remove)
                                    />
                                </div>
                            }
                        })
                        .collect::<Vec<_>>()
                }}
            </div>
            <div class="compose">
                <Composer
                    draft=draft
                    attachment=attachment
                    send=send
                    sending=sending
                    err=err
                />
            </div>
            {move || {
                let path = reacting.get();
                let (message, path) = path.split_first()?;
                let (target, on, reactions, depth) = messages.with(|messages| {
                    let message = messages.iter().find(|row| row.id == *message)?;
                    let (trail, reactions) = descend(&message.reactions, path);
                    let on = trail.last().map(|on| (on.emoji.clone(), on.by.clone()));
                    let target = trail.last().map_or(&message.id, |on| &on.id).clone();
                    Some((target, on, reactions.to_vec(), trail.len()))
                })?;
                let open = Switch::ReactToReactions.on().then(|| {
                    Callback::new(move |id: String| {
                        reacting.update(|path| {
                            path.truncate(depth + 1);
                            path.push(id);
                        })
                    })
                });
                Some(view! {
                    <ReactionSheet
                        reactions=reactions
                        on=on
                        toggle=move |emoji, remove| react(target.clone(), emoji, remove)
                        open=open
                        up=move || reacting.update(|path| path.truncate(depth))
                        close=move || reacting.set(Vec::new())
                    />
                })
            }}
            {move || {
                viewer
                    .get()
                    .map(|url| {
                        view! {
                            <div class="viewer" on:click=move |_| viewer.set(None)>
                                {if url.is_empty() {
                                    view! { <span>"loading…"</span> }.into_any()
                                } else {
                                    view! { <img src=url /> }.into_any()
                                }}
                            </div>
                        }
                    })
            }}
        </main>
    }
}

/// The message composer — attachment preview + picker, text box, send.
/// Shared by the live chat and the draft chat (project 6 S1): one composer,
/// so a first message can do everything a reply can.
#[component]
pub(crate) fn Composer(
    draft: RwSignal<String>,
    attachment: RwSignal<Option<(OutgoingImage, String)>>,
    send: impl Fn() + Copy + Send + 'static,
    /// True while the caller's send is in flight — disables the button
    /// (S4); the caller's own guard covers the Enter path.
    sending: RwSignal<bool>,
    /// Start with the cursor in the message box: for a screen there is
    /// nothing to do on but write.
    #[prop(optional)]
    focus: bool,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let message_box = NodeRef::<leptos::html::Textarea>::new();
    Effect::new(move |_| {
        if focus && let Some(message_box) = message_box.get() {
            let _ = message_box.focus();
        }
    });
    let attach = move |ev: leptos::ev::Event| {
        let input = event_target::<web_sys::HtmlInputElement>(&ev);
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return;
        };
        spawn_local(async move {
            match image::prepare(&file).await {
                Ok(prepared) => attachment.set(Some(prepared)),
                Err(e) => err(e),
            }
        });
    };
    // Enter sends where a hardware keyboard is likely (fine pointer); on
    // touch, Enter stays a newline and the button is the send (S3).
    let enter_sends = !touch_device();
    let keydown = move |ev: leptos::ev::KeyboardEvent| {
        if enter_sends && ev.key() == "Enter" && !ev.shift_key() {
            ev.prevent_default();
            send();
        }
    };
    view! {
        {move || {
            attachment
                .get()
                .map(|(_, preview)| {
                    view! {
                        <div class="pending">
                            <img class="thumb" src=preview />
                            <button class="secondary" on:click=move |_| attachment.set(None)>
                                "remove image"
                            </button>
                        </div>
                    }
                })
        }}
        <div class="composer-row">
            // A label wrapping a hidden input: the file dialog behind a
            // tap-sized icon instead of the browser's raw file widget.
            <label class="attach" title="add a photo" aria-label="add a photo">
                <Glyph icon=icons::PHOTO />
                <input type="file" accept="image/*" hidden on:change=attach />
            </label>
            <textarea
                rows="2"
                placeholder="message"
                node_ref=message_box
                prop:value=move || draft.get()
                on:input=move |ev| draft.set(event_target_value(&ev))
                on:keydown=keydown
            />
            <button
                class="send"
                title="send"
                aria-label="send"
                disabled=move || sending.get()
                on:click=move |_| send()
            >
                <Glyph icon=icons::SEND />
            </button>
        </div>
    }
}

/// Coarse-pointer (touch) detection — the Enter-to-send policy's input.
pub(crate) fn touch_device() -> bool {
    window()
        .match_media("(pointer: coarse)")
        .ok()
        .flatten()
        .map(|query| query.matches())
        .unwrap_or(false)
}

/// hh:mm from the sender's wall-clock hint — display only, like the hint.
pub(crate) fn time_of(timestamp_ms: u64) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms as f64));
    format!("{:02}:{:02}", date.get_hours(), date.get_minutes())
}

/// Local calendar day of a wall-clock hint — the separator grouping key.
pub(crate) fn day_of(timestamp_ms: u64) -> (u32, u32, u32) {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms as f64));
    (date.get_full_year(), date.get_month(), date.get_date())
}

/// "today" / "yesterday" / "aug 12" (+ year when it differs) — the day
/// separator text. Display only, from the sender's hint, like `time_of`.
pub(crate) fn day_label(timestamp_ms: u64) -> String {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let now = js_sys::Date::now();
    let day = day_of(timestamp_ms);
    if day == day_of(now as u64) {
        return "today".to_string();
    }
    if day == day_of((now - 86_400_000.0) as u64) {
        return "yesterday".to_string();
    }
    // `% 12` keeps a hostile timestamp (Invalid Date → 0-ish fields) from
    // panicking the render — garbage in, a harmless wrong label out.
    let month = MONTHS[day.1 as usize % 12];
    if day.0 == day_of(now as u64).0 {
        format!("{month} {}", day.2)
    } else {
        format!("{month} {} {}", day.2, day.0)
    }
}
