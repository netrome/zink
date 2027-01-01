//! The zink UI (Leptos, CSR): presentation only. Every decision that isn't
//! layout — naming, ordering, threading, crypto — happens on the other side
//! of `invoke`, in the command layer and `zink-client` beneath it.

mod chat;
mod chats;
mod crop;
mod draft;
mod icons;
mod image;
mod invite;
mod invoke;
mod me;
mod nav;
mod onboarding;
mod people;
mod person;
mod picker;
mod profile;
mod reactions;
mod scanner;
#[cfg(feature = "web")]
mod web;
mod widgets;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;

use chat::ChatView;
use chats::ChatsView;
use draft::DraftChatView;
use me::{MeSectionView, MeView};
use nav::{Nav, View, Whom};
use onboarding::OnboardingView;
use people::PeopleView;
use person::{PersonView, SectionView};
use profile::EditView;
use zink_app_dto::{AppState, Inbox, Key, Message, PersonRef};

#[cfg(not(feature = "web"))]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    leptos::mount::mount_to_body(App);
}

/// In a browser the app first settles which version of itself runs (a
/// newer download takes over here, by a reload, and never later), then has
/// to be the only instance in its origin: the lock is taken before
/// anything opens a client or creates a key.
#[cfg(feature = "web")]
// Not the start function under test: the scanner's browser tests load this
// module too, and must not get an app mounted over them.
#[cfg_attr(not(test), wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    // Not leptos' `spawn_local`: its executor exists only once something
    // is mounted, which is what this is deciding.
    wasm_bindgen_futures::spawn_local(async {
        web::use_latest_version().await;
        if web::hold_instance_lock().await {
            leptos::mount::mount_to_body(App);
        } else {
            leptos::mount::mount_to_body(web::OpenElsewhere);
        }
    });
}

/// What only a browser needs said or asked; nothing in the native app,
/// which has neither limit.
#[cfg(feature = "web")]
fn storage_notice() -> impl IntoView {
    view! { <web::StorageNotice /> }
}

#[cfg(not(feature = "web"))]
fn storage_notice() -> impl IntoView {}

#[cfg(feature = "web")]
fn notification_setting() -> impl IntoView {
    view! { <web::NotificationSetting /> }
}

#[cfg(not(feature = "web"))]
fn notification_setting() -> impl IntoView {}

#[derive(Serialize)]
struct NoArgs {}

/// The contact device keys that are online right now (presence.md §4), as
/// the command layer last reported them. App-lifetime, in context: a marker
/// anywhere re-renders when it changes.
#[derive(Clone, Copy)]
pub(crate) struct Online(RwSignal<std::collections::BTreeSet<Key>>);

/// The online marker for whoever holds `keys`: shown while any of them is
/// online, absent otherwise — which claims nothing (no marker is "no
/// evidence", never "offline").
#[component]
pub(crate) fn OnlineDot(keys: Vec<Key>) -> impl IntoView {
    let Online(online) = expect_context::<Online>();
    move || {
        online
            .with(|online| keys.iter().any(|key| online.contains(key)))
            .then(|| view! { <span class="online" title="online"></span> })
    }
}

#[component]
fn App() -> impl IntoView {
    let view = RwSignal::new(View::Chats);
    let state = RwSignal::new(None::<AppState>);
    // True until a profile exists — drives the first-run onboarding takeover
    // (no tab bar) instead of dropping a new user into the full Me screen.
    let onboarding = RwSignal::new(false);
    let conversations = RwSignal::new(Inbox::default());
    let messages = RwSignal::new(Vec::<Message>::new());
    let status = RwSignal::new((String::new(), ""));
    // Screen state that must survive a tab bounce (S4, U8): views remount
    // on every switch, so anything half-typed lives up here, in
    // App-lifetime signals the views receive.
    let new_chat_picker = chats::NewChatPicker::default();
    let add_contact_form = people::AddContactForm::default();
    // Half-typed replies, keyed by conversation.
    let chat_drafts = RwSignal::new(std::collections::HashMap::<String, String>::new());

    // A stale ok-flash reads as fresh reassurance — fade it. Errors stay
    // until replaced or tapped away (tenet 7: problems don't self-dismiss).
    let flash_generation = StoredValue::new(0u64);
    let flash = move |text: String, class: &'static str| {
        let this = flash_generation.get_value() + 1;
        flash_generation.set_value(this);
        status.set((text, class));
        if class == "ok" {
            set_timeout(
                move || {
                    if flash_generation.get_value() == this {
                        status.set((String::new(), ""));
                    }
                },
                std::time::Duration::from_secs(4),
            );
        }
    };
    let ok = move |text: &str| flash(text.to_string(), "ok");
    let err = move |text: String| flash(format!("❌ {text}"), "err");

    // A friend's code that came in by invite link (S10), until the screen
    // it belongs on takes it. Only a browser is opened by links.
    let invite = RwSignal::new(None::<String>);
    #[cfg(feature = "web")]
    {
        invite.set(web::take_invite());
        // A link opened in the tab the app already runs in changes only the
        // fragment: no page load, so no start to read it at.
        window_event_listener(leptos::ev::hashchange, move |_| {
            if let Some(code) = web::take_invite() {
                invite.set(Some(code));
            }
        });
    }

    let load_state = move || {
        spawn_local(async move {
            match invoke::invoke::<AppState>("app_state", &NoArgs {}).await {
                Ok(loaded) => {
                    // First run (no profile) → the onboarding takeover. Only
                    // ever raised here: the takeover ends when the user
                    // leaves its last step, not when the profile it just
                    // saved shows up in a reload.
                    if loaded.name.is_none() {
                        onboarding.set(true);
                    }
                    state.set(Some(loaded));
                }
                Err(e) => err(e),
            }
        })
    };
    let load_conversations = move || {
        spawn_local(async move {
            match invoke::invoke::<Inbox>("conversations", &NoArgs {}).await {
                Ok(inbox) => conversations.set(inbox),
                Err(e) => err(e),
            }
        })
    };
    let load_messages = move |conversation: String| {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                conversation: &'a str,
                unattached: bool,
            }
            let args = Args {
                conversation: &conversation,
                unattached: reactions::Switch::Unattached.on(),
            };
            match invoke::invoke::<Vec<Message>>("messages", &args).await {
                Ok(list) => messages.set(list),
                Err(e) => err(e),
            }
        })
    };

    load_state();
    load_conversations();

    // Every arrival on a screen, opened or gone back to, re-reads what it
    // lists: it may have changed while another was showing.
    let nav = Nav::start(Callback::new(move |(next,): (View,)| {
        match &next {
            View::Chats => load_conversations(),
            View::Chat { id, .. } => {
                // Don't flash the previous chat's rows under the new
                // header (S4).
                messages.set(Vec::new());
                load_messages(id.clone());
            }
            View::People | View::Me | View::Mine { .. } => load_state(),
            View::Draft { .. }
            | View::Person { .. }
            | View::Key { .. }
            | View::Section { .. }
            | View::Edit { .. } => {}
        }
        view.set(next);
    }));
    let back = move || nav.back();

    // Presence (project 13). Showing: the set of online contact keys,
    // re-read whenever the command layer says it changed.
    let online = Online(RwSignal::new(std::collections::BTreeSet::new()));
    provide_context(online);
    let load_online = move || {
        spawn_local(async move {
            if let Ok(keys) = invoke::invoke::<Vec<Key>>("online", &NoArgs {}).await {
                online.0.set(keys.into_iter().collect());
            }
        })
    };
    load_online();
    invoke::on_event("presence", move |_| load_online());
    // Telling: "the user is here" is "this page is visible" — the one
    // signal the webview has in every shell (a backgrounded Android
    // activity, a minimized window and a hidden tab all hide the page).
    let report_foreground = move || {
        let foreground = !document().hidden();
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args {
                foreground: bool,
            }
            let _ = invoke::invoke::<serde::de::IgnoredAny>("set_foreground", &Args { foreground })
                .await;
        })
    };
    report_foreground();
    window_event_listener(leptos::ev::visibilitychange, move |_| report_foreground());

    // Live delivery (C4b): the Rust side emits `new-messages` per nudged
    // drain, per direct arrival (D5), and when a staged send finishes
    // delivering — which is what clears a message's "sending…" flag.
    // Always a re-render from the store; the event carries no content.
    let on_arrival = move || {
        load_conversations();
        if let View::Chat { id, .. } = view.get_untracked() {
            load_messages(id);
        }
    };
    invoke::on_event("new-messages", move |_| on_arrival());

    // …and the old poll stays as a coarse backstop (rendezvous doc §8:
    // belt & suspenders — covers a wedged subscription).
    invoke::every(60_000, move || {
        spawn_local(async move {
            if let Ok(new_count) = invoke::invoke::<usize>("refresh", &NoArgs {}).await
                && new_count > 0
            {
                on_arrival();
            }
        });
    });

    // A tapped notification opens its chat. The shell holds on to which one
    // until asked, because the tap may be what started the app.
    let open_tapped = move || {
        spawn_local(async move {
            let Ok(Some(id)) =
                invoke::invoke::<Option<String>>("take_tapped_chat", &NoArgs {}).await
            else {
                return;
            };
            match invoke::invoke::<Inbox>("conversations", &NoArgs {}).await {
                Ok(inbox) => {
                    let mut chats = inbox.conversations.into_iter().chain(inbox.requests);
                    // Not among them (a request past the cap): stay put.
                    if let Some(chat) = chats.find(|chat| chat.id == id) {
                        nav.open(View::Chat {
                            id,
                            label: chat.label,
                        });
                    }
                }
                Err(e) => err(e),
            }
        })
    };
    invoke::on_event("chat-tapped", move |_| open_tapped());
    open_tapped();

    let open_chat = move |id: String, label: String| nav.open(View::Chat { id, label });
    let start_draft = move |to: Vec<PersonRef>| nav.open(View::Draft { to });
    let open_person = move |id: String| nav.open(View::Person { id });
    let open_key = move |key: Key| nav.open(View::Key { key });
    let shell = person::Shell {
        open: Callback::new(move |(view,): (View,)| nav.open(view)),
        back: Callback::new(move |()| nav.back()),
        reload: Callback::new(move |()| load_state()),
        ok: Callback::new(move |(text,): (String,)| ok(&text)),
        err: Callback::new(move |(text,): (String,)| err(text)),
    };
    // Onboarding done → drop the takeover and land on Chats.
    let finish_onboarding = move || {
        onboarding.set(false);
        load_state();
        nav.open(View::Chats);
    };
    // …or, having joined by a friend's invite, in a chat with them
    // (project 12): a draft, since nothing has been said yet.
    let finish_joined = move |friend: PersonRef| {
        onboarding.set(false);
        load_state();
        load_conversations();
        nav.open(View::Draft { to: vec![friend] });
    };

    // An invite reaching a user who is already set up is a contact to add,
    // on People. (A new user's setup takes it instead.)
    Effect::new(move |_| {
        if invite.with(Option::is_some) && state.with(Option::is_some) && !onboarding.get() {
            nav.open(View::People);
        }
    });

    view! {
        // Above both the takeover and the app: setup has problems to
        // report too (a name not chosen, a relay that refused).
        <div
            id="status"
            class=move || status.get().1
            on:click=move |_| status.set((String::new(), ""))
        >
            {move || status.get().0}
        </div>
        {move || {
            if onboarding.get() {
                return view! {
                    <OnboardingView
                        state=state
                        invite=invite
                        reload=load_state
                        on_done=finish_onboarding
                        on_joined=finish_joined
                        err=err
                    />
                }
                    .into_any();
            }
            view! {
        {move || match view.get() {
            View::Chats => view! {
                <ChatsView
                    conversations=conversations
                    state=state
                    picker=new_chat_picker
                    open_chat=open_chat
                    start_draft=start_draft
                    open_key=open_key
                />
            }
            .into_any(),
            View::Draft { to } => view! {
                <DraftChatView
                    to=to
                    open_chat=open_chat
                    back=back
                    ok=ok
                    err=err
                />
            }
            .into_any(),
            View::Chat { id, label } => view! {
                <ChatView
                    id=id
                    label=label
                    messages=messages
                    state=state
                    drafts=chat_drafts
                    reload_messages=load_messages
                    open_key=open_key
                    back=back
                    ok=ok
                    err=err
                />
            }
            .into_any(),
            View::People => view! {
                <PeopleView
                    state=state
                    reload=load_state
                    form=add_contact_form
                    invite=invite
                    open_person=open_person
                    ok=ok
                    err=err
                />
            }
            .into_any(),
            View::Person { id } => view! {
                <PersonView target=person::PageTarget::Person(id) shell=shell />
            }
            .into_any(),
            View::Key { key } => view! {
                <PersonView target=person::PageTarget::Key(key) shell=shell />
            }
            .into_any(),
            View::Section { of, section } => view! {
                <SectionView of=of section=section shell=shell />
            }
            .into_any(),
            View::Me => view! { <MeView state=state shell=shell /> }.into_any(),
            View::Mine { section } => view! {
                <MeSectionView section=section state=state shell=shell />
            }
            .into_any(),
            View::Edit { whom } => view! {
                <EditView whom=whom reload=load_state back=back ok=ok err=err />
            }
            .into_any(),
        }}
        <nav class="tabbar">
            <button
                class:active=move || {
                    matches!(view.get(), View::Chats | View::Chat { .. } | View::Draft { .. })
                }
                on:click=move |_| nav.open(View::Chats)
            >
                <icons::Glyph icon=icons::CHAT />
                "Chats"
                {move || {
                    // Conversations with something unrendered (S7).
                    let unread = conversations
                        .with(|inbox| {
                            inbox
                                .conversations
                                .iter()
                                .filter(|conversation| conversation.unread > 0)
                                .count()
                        });
                    (unread > 0).then(|| view! { <span class="badge">{unread}</span> })
                }}
            </button>
            <button
                class:active=move || {
                    matches!(
                        view.get(),
                        View::People
                            | View::Person { .. }
                            | View::Key { .. } | View::Section { .. }
                            | View::Edit { whom: Whom::Person(_) }
                    )
                }
                on:click=move |_| nav.open(View::People)
            >
                <icons::Glyph icon=icons::PEOPLE />
                "People"
            </button>
            <button
                class:active=move || {
                    matches!(
                        view.get(),
                        View::Me | View::Mine { .. } | View::Edit { whom: Whom::Me }
                    )
                }
                on:click=move |_| nav.open(View::Me)
            >
                <icons::Glyph icon=icons::ME />
                "Me"
            </button>
        </nav>
            }
                .into_any()
        }}
    }
}

/// The best-believed avatar for a key as a data URL — `None` when nothing
/// is claimed or fetchable (render nothing; display data is best-effort).
async fn avatar_data_url(subject: &str) -> Result<Option<String>, String> {
    #[derive(Serialize)]
    struct Args<'a> {
        subject: &'a str,
    }
    let args = Args { subject };
    let b64 = invoke::invoke::<Option<String>>("avatar", &args).await?;
    Ok(b64.map(|b64| image::data_url(&b64)))
}
