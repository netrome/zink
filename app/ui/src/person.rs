//! A person's page, for contacts and strangers alike (project 7,
//! ui-design-system.md §1): the front is who they are to me and whatever
//! needs my attention. The rest is one tap down, in `sections`.

mod friends;
mod sections;
mod stranger;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use serde::de::IgnoredAny;
use zink_app_dto::{
    Conversation, DeviceCard, Key, LabelConflict, PersonInfo, PersonPage, PersonRef,
};

use crate::icons::{self, Glyph, IconButton};
use crate::nav::{View, Whom};
use crate::profile::ProfileHeader;
use crate::widgets::LinkRow;
use crate::{avatar_data_url, invoke};
pub(crate) use friends::Friend;
pub(crate) use sections::SectionView;
use stranger::StrangerActs;

/// Whose page (project 7 S3): a contact person by opaque id, or a bare
/// key — one page, two variants. Ids identify; labels only display (the
/// header renders from the fetched page, and a rename never invalidates
/// the target).
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum PageTarget {
    Person(String),
    Key(Key),
}

/// The pages under a person's.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Section {
    Conversations,
    Devices,
    /// One of their devices, by its key.
    Device(Key),
    /// What I tell friends about them, and what friends tell me.
    Friends,
    /// What one friend says about them.
    Friend(Friend),
    /// Choosing one to ask.
    AskFriend,
    More,
}

/// What a page about a person needs of the app around it.
#[derive(Clone, Copy)]
pub(crate) struct Shell {
    /// Go to another screen.
    pub open: Callback<(View,)>,
    pub back: Callback<()>,
    /// Re-read the app-wide state: people, names.
    pub reload: Callback<()>,
    pub ok: Callback<(String,)>,
    pub err: Callback<(String,)>,
}

/// A person's page as loaded, and the way to change something on it. The
/// front and every section hold one of their own.
#[derive(Clone, Copy)]
struct Loaded {
    target: StoredValue<PageTarget>,
    page: RwSignal<Option<PersonPage>>,
    shell: Shell,
}

impl Loaded {
    fn new(target: PageTarget, shell: Shell) -> Self {
        Self {
            target: StoredValue::new(target),
            page: RwSignal::new(None),
            shell,
        }
    }

    /// Read the page from this device's own stores. Asks nobody.
    async fn load(self) {
        match fetch_page(&self.target.get_value()).await {
            Ok(page) => self.page.set(Some(page)),
            Err(e) => self.shell.err.run((e,)),
        }
    }

    /// Run a command that changes something about the person, say `done`,
    /// and show the page as it is now. Reloads after a failure too: a
    /// checkbox has already moved by then.
    fn act(self, command: &'static str, args: impl Serialize + 'static, done: String) {
        spawn_local(async move {
            match invoke::invoke::<IgnoredAny>(command, &args).await {
                Ok(_) => self.shell.ok.run((done,)),
                Err(e) => self.shell.err.run((e,)),
            }
            self.shell.reload.run(());
            self.load().await;
        });
    }

    /// Go where a message to them alone is written: the latest chat with
    /// exactly them, or a new one if there is none.
    fn message(self, to: PersonRef) {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args<'a> {
                to: [&'a str; 1],
            }
            let args = Args { to: [&to.id] };
            let chats = match invoke::invoke::<Vec<Conversation>>("conversations_with", &args).await
            {
                Ok(chats) => chats,
                Err(e) => return self.shell.err.run((e,)),
            };
            // The user may have left the page meanwhile.
            if self.page.try_get_untracked().is_none() {
                return;
            }
            let view = match chats.into_iter().next() {
                Some(Conversation { id, label, .. }) => View::Chat { id, label },
                None => View::Draft { to: vec![to] },
            };
            self.shell.open.run((view,));
        });
    }

    /// Open one of the pages under this one.
    fn open_section(self, section: Section) {
        // A key's page may have become a contact's since it was opened.
        let person = self
            .page
            .with_untracked(|page| page.as_ref()?.person.as_ref().map(|info| info.id.clone()));
        let of = person.map_or_else(|| self.target.get_value(), PageTarget::Person);
        self.shell.open.run((View::Section { of, section },));
    }
}

/// Arguments of the commands that act on one key.
#[derive(Serialize)]
struct ByKey {
    key: String,
}

async fn fetch_page(target: &PageTarget) -> Result<PersonPage, String> {
    match target {
        PageTarget::Person(id) => {
            #[derive(Serialize)]
            struct Args<'a> {
                id: &'a str,
            }
            invoke::invoke::<PersonPage>("person_page", &Args { id }).await
        }
        PageTarget::Key(key) => {
            #[derive(Serialize)]
            struct Args<'a> {
                key: &'a str,
            }
            invoke::invoke::<PersonPage>("key_page", &Args { key: key.as_str() }).await
        }
    }
}

/// The front of a person's page. Opening it renders local stores only; its
/// one automatic network act is the rate-limited subject-refresh, which
/// asks nobody but the subject — a stranger's page fires nothing.
#[component]
pub(crate) fn PersonView(target: PageTarget, shell: Shell) -> impl IntoView {
    let loaded = Loaded::new(target, shell);
    let page = loaded.page;

    spawn_local(async move {
        loaded.load().await;
        // The subject-refresh (contacts only): over an authenticated
        // channel, so no third party learns the page was opened.
        let contact_keys = page.with_untracked(|page| {
            let page = page.as_ref()?;
            page.person.as_ref()?;
            Some(page.devices.iter().map(|card| card.key.clone()).collect())
        });
        if let Some(keys) = contact_keys {
            #[derive(Serialize)]
            struct Args {
                keys: Vec<Key>,
            }
            if let Ok(true) = invoke::invoke::<bool>("page_refresh", &Args { keys }).await {
                loaded.load().await;
            }
        }
    });

    let photo = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let Some(key) = page.with(|page| page.as_ref().map(|page| page.avatar_key.clone())) else {
            return;
        };
        spawn_local(async move {
            if !key.0.is_empty()
                && let Ok(url) = avatar_data_url(key.as_str()).await
            {
                photo.set(url);
            }
        });
    });

    view! {
        <main>
            <IconButton icon=icons::BACK name="back" press=move || shell.back.run(()) />
            {move || {
                page.get()
                    .map(|current| {
                        let warnings = warnings(&current.devices);
                        let devices = devices_row(&current.devices);
                        match (current.person, current.stranger) {
                            (Some(person), _) => {
                                let line = other_name(&current.label, &current.devices)
                                    .map(|name| format!("calls themself \u{201c}{name}\u{201d}"));
                                let edit_id = person.id.clone();
                                let edit = Callback::new(move |()| {
                                    shell
                                        .open
                                        .run((
                                            View::Edit {
                                                whom: Whom::Person(edit_id.clone()),
                                            },
                                        ))
                                });
                                let to = PersonRef {
                                    id: person.id.clone(),
                                    label: current.label.clone(),
                                };
                                view! {
                                    <ProfileHeader
                                        photo=photo
                                        name=current.label
                                        line=line
                                        edit=Some(edit)
                                    />
                                    <div class="profile-actions">
                                        <button on:click=move |_| {
                                            loaded.message(to.clone())
                                        }>
                                            <Glyph icon=icons::CHAT />
                                            "message"
                                        </button>
                                    </div>
                                    <Warnings warnings=warnings loaded=loaded />
                                    <Conflicts
                                        conflicts=current.conflicts
                                        person=person
                                        loaded=loaded
                                    />
                                    <LinkRow
                                        name="conversations"
                                        press=move || loaded.open_section(Section::Conversations)
                                    />
                                    <DevicesRow row=devices loaded=loaded />
                                    <LinkRow
                                        name="shared with friends"
                                        press=move || loaded.open_section(Section::Friends)
                                    />
                                    <LinkRow
                                        name="more"
                                        press=move || loaded.open_section(Section::More)
                                    />
                                }
                                    .into_any()
                            }
                            (None, stranger) => {
                                view! {
                                    <ProfileHeader
                                        photo=photo
                                        name=current.label
                                        line=Some("not a contact".to_string())
                                        edit=None
                                    />
                                    <Warnings warnings=warnings loaded=loaded />
                                    {stranger
                                        .map(|info| {
                                            view! { <StrangerActs info=info loaded=loaded /> }
                                        })}
                                    <DevicesRow row=devices loaded=loaded />
                                    <LinkRow
                                        name="what friends say"
                                        press=move || loaded.open_section(Section::Friends)
                                    />
                                }
                                    .into_any()
                            }
                        }
                    })
            }}
        </main>
    }
}

/// The disavowals of any of their devices, each with the device it is
/// about: `(device, warning)`. Shown on the front, never only further in.
fn warnings(devices: &[DeviceCard]) -> Vec<(Key, String)> {
    let several = devices.len() > 1;
    devices
        .iter()
        .flat_map(|card| {
            card.disavowals.iter().map(move |warning| {
                let line = match several {
                    true => format!("{}: {warning}", device_name(card)),
                    false => warning.clone(),
                };
                (card.key.clone(), line)
            })
        })
        .collect()
}

#[component]
fn Warnings(warnings: Vec<(Key, String)>, loaded: Loaded) -> impl IntoView {
    warnings
        .into_iter()
        .map(|(device, line)| {
            view! {
                <div class="wild">
                    <LinkRow
                        name=line
                        press=move || loaded.open_section(Section::Device(device.clone()))
                    />
                </div>
            }
        })
        .collect::<Vec<_>>()
}

/// Another of my devices has renamed them, and I had too (S6): provenance
/// shown, nothing arbitrates — taking theirs is just a rename.
#[component]
fn Conflicts(conflicts: Vec<LabelConflict>, person: PersonInfo, loaded: Loaded) -> impl IntoView {
    #[derive(Serialize)]
    struct Rename {
        id: String,
        new: String,
    }
    conflicts
        .into_iter()
        .map(|conflict| {
            let LabelConflict { theirs, from } = conflict;
            let id = person.id.clone();
            let line = format!("your {from} calls them \u{201c}{theirs}\u{201d}");
            let use_theirs = move |_| {
                let args = Rename {
                    id: id.clone(),
                    new: theirs.clone(),
                };
                loaded.act("rename_person", args, format!("renamed to {theirs}"));
            };
            view! {
                <div class="row">
                    <span class="dim">{line}</span>
                    <button class="secondary" on:click=use_theirs>
                        "use theirs"
                    </button>
                </div>
            }
        })
        .collect::<Vec<_>>()
}

/// The row that leads to their devices: straight to the one, or to a list.
fn devices_row(devices: &[DeviceCard]) -> (String, String, Section) {
    match devices {
        [only] => (
            "device".to_string(),
            only.device_label.clone().unwrap_or_default(),
            Section::Device(only.key.clone()),
        ),
        several => (
            "devices".to_string(),
            several.len().to_string(),
            Section::Devices,
        ),
    }
}

#[component]
fn DevicesRow(row: (String, String, Section), loaded: Loaded) -> impl IntoView {
    let (name, detail, section) = row;
    view! {
        <LinkRow name=name detail=detail press=move || loaded.open_section(section.clone()) />
    }
}

/// What a device is called: what it says it is, else my name for the entry.
fn device_name(card: &DeviceCard) -> String {
    card.device_label
        .clone()
        .unwrap_or_else(|| card.petname.clone())
}

/// The name they give themself, when it is not the one I know them by.
fn other_name(label: &str, devices: &[DeviceCard]) -> Option<String> {
    devices
        .iter()
        .filter_map(|card| card.self_name.as_ref())
        .find(|name| *name != label)
        .cloned()
}
