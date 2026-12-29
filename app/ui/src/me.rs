//! My own page: the same front as anyone's (`profile`), with my code where
//! a contact has "message". Settings and devices are a tap further in.

mod code;
mod devices;
mod diagnostics;
mod settings;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use serde::de::IgnoredAny;
use zink_app_dto::{AppState, Key};

use crate::icons::{self, Glyph, IconButton};
use crate::nav::{View, Whom};
use crate::person::Shell;
use crate::profile::ProfileHeader;
use crate::widgets::{LinkRow, TopBar};
use crate::{avatar_data_url, invoke};

/// The pages under Me.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum MeSection {
    /// My QR code and invite link.
    Code,
    Settings,
    /// One of my relays, by its full spec.
    Relay(String),
    AddRelay,
    Devices,
    /// Another device of mine, by its key.
    Device(Key),
    LinkDevice,
    Diagnostics,
}

impl MeSection {
    fn title(&self) -> &'static str {
        match self {
            MeSection::Code => "your code",
            MeSection::Settings => "settings",
            MeSection::Relay(_) => "relay",
            MeSection::AddRelay => "add a relay",
            MeSection::Devices => "your devices",
            MeSection::Device(_) => "device",
            MeSection::LinkDevice => "link a device",
            MeSection::Diagnostics => "diagnostics",
        }
    }
}

/// My state as the app last read it, and the app around the page.
#[derive(Clone, Copy)]
struct Me {
    state: RwSignal<Option<AppState>>,
    shell: Shell,
}

impl Me {
    fn open(self, section: MeSection) {
        self.shell.open.run((View::Mine { section },));
    }

    /// Back from the page that calls this. What it returns does nothing once
    /// the page has been left: a save can outlast it.
    fn leaving(self) -> impl Fn() + Copy + Send + Sync + 'static {
        let here = RwSignal::new(());
        move || {
            if here.try_get_untracked().is_some() {
                self.shell.back.run(());
            }
        }
    }

    /// Run a command that changes something of mine, and say `done`.
    /// `then` runs after a success. The state is re-read either way: a
    /// checkbox has already moved by then.
    fn act(
        self,
        command: &'static str,
        args: impl Serialize + 'static,
        done: &'static str,
        then: impl FnOnce() + 'static,
    ) {
        spawn_local(async move {
            match invoke::invoke::<IgnoredAny>(command, &args).await {
                Ok(_) => {
                    self.shell.ok.run((done.to_string(),));
                    then();
                }
                Err(e) => self.shell.err.run((e,)),
            }
            self.shell.reload.run(());
        });
    }
}

#[component]
pub(crate) fn MeView(state: RwSignal<Option<AppState>>, shell: Shell) -> impl IntoView {
    let me = Me { state, shell };
    let photo = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let Some(key) = state.with(|state| state.as_ref().map(|state| state.my_key.clone())) else {
            return;
        };
        spawn_local(async move {
            if let Ok(url) = avatar_data_url(key.as_str()).await {
                let _ = photo.try_set(url);
            }
        });
    });

    view! {
        <main>
            <div class="corner">
                <IconButton
                    icon=icons::SETTINGS
                    name="settings"
                    press=move || me.open(MeSection::Settings)
                />
            </div>
            {move || {
                state
                    .get()
                    .map(|state| {
                        let edit = Callback::new(move |()| {
                            shell.open.run((View::Edit { whom: Whom::Me },))
                        });
                        let others = match state.devices.len() {
                            0 => String::new(),
                            others => (others + 1).to_string(),
                        };
                        view! {
                            <ProfileHeader
                                photo=photo
                                name=state.name.unwrap_or_default()
                                line=state.device_label
                                edit=Some(edit)
                            />
                            <div class="profile-actions">
                                <button on:click=move |_| me.open(MeSection::Code)>
                                    <Glyph icon=icons::CODE />
                                    "show my code"
                                </button>
                            </div>
                            {state
                                .relays
                                .is_empty()
                                .then(|| view! { <NoRelay me=me /> })}
                            {crate::storage_notice()}
                            <LinkRow
                                name="devices"
                                detail=others
                                press=move || me.open(MeSection::Devices)
                            />
                        }
                    })
            }}
        </main>
    }
}

/// Nobody can write to me while this shows.
#[component]
fn NoRelay(me: Me) -> impl IntoView {
    view! {
        <div class="wild">
            <LinkRow
                name="no relay yet — friends can't reach you. add one"
                press=move || me.open(MeSection::AddRelay)
            />
        </div>
    }
}

#[component]
pub(crate) fn MeSectionView(
    section: MeSection,
    state: RwSignal<Option<AppState>>,
    shell: Shell,
) -> impl IntoView {
    let me = Me { state, shell };
    let title = section.title();
    view! {
        <main>
            <TopBar title=title back=move || shell.back.run(()) />
            {match section {
                MeSection::Code => view! { <code::Code me=me /> }.into_any(),
                MeSection::Settings => view! { <settings::Settings me=me /> }.into_any(),
                MeSection::Relay(spec) => view! { <settings::Relay spec=spec me=me /> }.into_any(),
                MeSection::AddRelay => view! { <settings::AddRelay me=me /> }.into_any(),
                MeSection::Devices => view! { <devices::Devices me=me /> }.into_any(),
                MeSection::Device(key) => view! { <devices::Device key=key me=me /> }.into_any(),
                MeSection::LinkDevice => view! { <devices::LinkDevice me=me /> }.into_any(),
                MeSection::Diagnostics => view! { <diagnostics::Diagnostics me=me /> }.into_any(),
            }}
        </main>
    }
}
