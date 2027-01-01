//! What every profile has in common, mine or anyone's: the header, and the
//! screen its edit button opens. Editing a contact changes my lens on them
//! and editing myself changes what I claim. It is the same screen, and it
//! says who will see the change.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use serde::de::IgnoredAny;
use zink_app_dto::{AppState, PersonPage};

use crate::crop::CropSheet;
use crate::icons::{self, IconButton};
use crate::nav::Whom;
use crate::{NoArgs, avatar_data_url, image, invoke};

/// The top of a profile: photo, name, one line under it.
#[component]
pub(crate) fn ProfileHeader(
    #[prop(into)] photo: Signal<Option<String>>,
    name: String,
    /// The line under the name; nothing to say, no line.
    line: Option<String>,
    /// Opens the edit screen. `None` for a stranger: there is no lens to
    /// edit until they are a contact.
    edit: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <div class="profile">
            <Portrait photo=photo name=name.clone() />
            <div class="profile-name">
                <h2>{name}</h2>
                {edit
                    .map(|edit| {
                        view! {
                            <IconButton icon=icons::EDIT name="edit" press=move || edit.run(()) />
                        }
                    })}
            </div>
            {line.map(|line| view! { <div class="dim">{line}</div> })}
        </div>
    }
}

/// A large photo, or the name's first letter while there is none.
#[component]
fn Portrait(#[prop(into)] photo: Signal<Option<String>>, name: String) -> impl IntoView {
    let initial = name
        .chars()
        .next()
        .map(|first| first.to_uppercase().to_string());
    move || match photo.get() {
        Some(url) => view! { <img class="avatar portrait" src=url alt="" /> }.into_any(),
        None => view! {
            <div class="avatar portrait" aria-hidden="true">{initial.clone()}</div>
        }
        .into_any(),
    }
}

/// A profile as the edit screen found it.
#[derive(Clone)]
struct Stored {
    name: String,
    /// What this device is called. Mine only: theirs is theirs to say.
    device_label: Option<String>,
    /// The key the photo is looked up, and for a contact set, by.
    photo_key: String,
    /// Whether the photo is one I chose for them, and can take back.
    photo_is_mine: bool,
}

/// A change to the photo, waiting for save.
#[derive(Clone)]
enum PhotoEdit {
    Keep,
    /// The picked image, ready to send.
    Set(String),
    /// Back to the photo they chose themself.
    UseTheirs,
}

#[component]
pub(crate) fn EditView(
    whom: Whom,
    reload: impl Fn() + Copy + Send + 'static,
    back: impl Fn() + Copy + Send + 'static,
    ok: impl Fn(&str) + Copy + Send + 'static,
    err: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let audience = match &whom {
        Whom::Me => "your contacts see this",
        Whom::Person(_) => "only you see this — it changes nothing for them",
    };
    let whom = StoredValue::new(whom);
    let stored = RwSignal::new(None::<Stored>);
    let name = RwSignal::new(String::new());
    let device_label = RwSignal::new(String::new());
    let shown_photo = RwSignal::new(None::<String>);
    let photo = RwSignal::new(PhotoEdit::Keep);
    // A picked picture, while its square is being chosen.
    let cropping = RwSignal::new_local(None::<web_sys::ImageBitmap>);
    let saving = RwSignal::new(false);

    spawn_local(async move {
        match load(&whom.get_value()).await {
            Ok(loaded) => {
                let key = loaded.photo_key.clone();
                name.set(loaded.name.clone());
                device_label.set(loaded.device_label.clone().unwrap_or_default());
                stored.set(Some(loaded));
                // The photo may take a fetch; one picked meanwhile stays.
                if let Ok(url) = avatar_data_url(&key).await
                    && matches!(photo.get_untracked(), PhotoEdit::Keep)
                {
                    shown_photo.set(url);
                }
            }
            Err(e) => err(e),
        }
    });

    let pick = move |ev: leptos::ev::Event| {
        let input = event_target::<web_sys::HtmlInputElement>(&ev);
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return;
        };
        // Or picking the same file again, after a cancel, is no change.
        input.set_value("");
        spawn_local(async move {
            match image::decode(&file).await {
                Ok(bitmap) => cropping.set(Some(bitmap)),
                Err(e) => err(e),
            }
        });
    };
    let cropped = move |(b64, preview): (String, String)| {
        photo.set(PhotoEdit::Set(b64));
        shown_photo.set(Some(preview));
        cropping.set(None);
    };
    let use_theirs = move |_| {
        photo.set(PhotoEdit::UseTheirs);
        shown_photo.set(None);
    };

    let save = move |_| {
        let Some(before) = stored.get_untracked() else {
            return;
        };
        let name = name.get_untracked().trim().to_string();
        if name.is_empty() {
            return err("a name can't be empty".into());
        }
        let device_label = device_label.get_untracked().trim().to_string();
        let photo = photo.get_untracked();
        saving.set(true);
        spawn_local(async move {
            let outcome = match whom.get_value() {
                Whom::Me => save_me(&before, &name, &device_label, &photo).await,
                Whom::Person(id) => save_person(&id, &before, &name, &photo).await,
            };
            saving.set(false);
            // Also after a failure: part of it may have been saved.
            reload();
            match outcome {
                Ok(()) => {
                    ok("saved");
                    back();
                }
                Err(e) => err(e),
            }
        });
    };

    view! {
        <main>
            <IconButton icon=icons::BACK name="back" press=back />
            {move || {
                stored
                    .get()
                    .map(|before| {
                        let can_use_theirs = move || {
                            before.photo_is_mine && matches!(photo.get(), PhotoEdit::Keep)
                        };
                        view! {
                            <div class="profile">
                                <Portrait photo=shown_photo name=before.name.clone() />
                                <label class="button secondary">
                                    "choose a photo"
                                    <input type="file" accept="image/*" on:change=pick />
                                </label>
                                {move || {
                                    can_use_theirs()
                                        .then(|| {
                                            view! {
                                                <button class="secondary" on:click=use_theirs>
                                                    "use their photo instead"
                                                </button>
                                            }
                                        })
                                }}
                            </div>
                            <label class="field">
                                "name"
                                <input
                                    placeholder="name"
                                    prop:value=move || name.get()
                                    on:input=move |ev| name.set(event_target_value(&ev))
                                />
                            </label>
                            {before
                                .device_label
                                .is_some()
                                .then(|| {
                                    view! {
                                        <label class="field">
                                            "this device"
                                            <input
                                                placeholder="phone, laptop… (optional)"
                                                prop:value=move || device_label.get()
                                                on:input=move |ev| {
                                                    device_label.set(event_target_value(&ev))
                                                }
                                            />
                                        </label>
                                    }
                                })}
                            <div class="dim">{audience}</div>
                            <button disabled=move || saving.get() on:click=save>
                                "save"
                            </button>
                        }
                    })
            }}
            {move || {
                cropping
                    .get()
                    .map(|bitmap| {
                        view! {
                            <CropSheet
                                bitmap=bitmap
                                done=cropped
                                cancel=move || cropping.set(None)
                                err=err
                            />
                        }
                    })
            }}
        </main>
    }
}

async fn load(whom: &Whom) -> Result<Stored, String> {
    match whom {
        Whom::Me => {
            let me = invoke::invoke::<AppState>("app_state", &NoArgs {}).await?;
            Ok(Stored {
                name: me.name.unwrap_or_default(),
                device_label: Some(me.device_label.unwrap_or_default()),
                photo_key: me.my_key.0,
                photo_is_mine: false,
            })
        }
        Whom::Person(id) => {
            #[derive(Serialize)]
            struct Args<'a> {
                id: &'a str,
            }
            let page = invoke::invoke::<PersonPage>("person_page", &Args { id }).await?;
            Ok(Stored {
                name: page.label,
                device_label: None,
                photo_key: page.avatar_key.0,
                photo_is_mine: page.has_local_avatar,
            })
        }
    }
}

/// What `set_profile` saves, which it does whole: to change one part, read
/// it, change that, and save it.
#[derive(Serialize)]
pub(crate) struct Profile {
    pub name: String,
    pub relays: Vec<String>,
    /// Empty keeps the stored one.
    pub device_label: String,
}

pub(crate) async fn stored_profile() -> Result<Profile, String> {
    let me = invoke::invoke::<AppState>("app_state", &NoArgs {}).await?;
    Ok(Profile {
        name: me.name.unwrap_or_default(),
        relays: me.relays,
        device_label: me.device_label.unwrap_or_default(),
    })
}

pub(crate) async fn save_profile(profile: &Profile) -> Result<(), String> {
    let outcome = invoke::invoke::<IgnoredAny>("set_profile", profile).await;
    // Without a relay the profile is saved, and what fails is making the
    // code to show for it.
    if profile.relays.is_empty() {
        return Ok(());
    }
    outcome.map(|_| ())
}

async fn save_me(
    before: &Stored,
    name: &str,
    device_label: &str,
    photo: &PhotoEdit,
) -> Result<(), String> {
    let label_before = before.device_label.as_deref().unwrap_or_default();
    // An empty label keeps the current one, so clearing it is no change.
    let relabelled = !device_label.is_empty() && device_label != label_before;
    if name != before.name || relabelled {
        let mut profile = stored_profile().await?;
        profile.name = name.to_string();
        profile.device_label = device_label.to_string();
        save_profile(&profile).await?;
    }
    if let PhotoEdit::Set(image) = photo {
        #[derive(Serialize)]
        struct Args<'a> {
            image: &'a str,
        }
        invoke::invoke::<IgnoredAny>("set_avatar", &Args { image }).await?;
    }
    Ok(())
}

async fn save_person(
    id: &str,
    before: &Stored,
    name: &str,
    photo: &PhotoEdit,
) -> Result<(), String> {
    if name != before.name {
        #[derive(Serialize)]
        struct Args<'a> {
            id: &'a str,
            new: &'a str,
        }
        invoke::invoke::<IgnoredAny>("rename_person", &Args { id, new: name }).await?;
    }
    let key = before.photo_key.as_str();
    match photo {
        PhotoEdit::Keep => {}
        PhotoEdit::Set(image) => {
            #[derive(Serialize)]
            struct Args<'a> {
                key: &'a str,
                image: &'a str,
            }
            invoke::invoke::<IgnoredAny>("set_local_avatar", &Args { key, image }).await?;
        }
        PhotoEdit::UseTheirs => {
            #[derive(Serialize)]
            struct Args<'a> {
                key: &'a str,
            }
            invoke::invoke::<IgnoredAny>("clear_local_avatar", &Args { key }).await?;
        }
    }
    Ok(())
}
