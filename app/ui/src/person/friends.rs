//! Friends' words about a person (web-of-trust.md §6): what each chose to
//! share, never their private name for them. A friend's words stay on their
//! own page, marked as theirs. Nothing here changes who anyone is to me.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use zink_app_dto::{AppState, ContactRow, FriendLens, Key, PersonPage, WhoIsReport};

use super::{Loaded, Section, Shell};
use crate::profile::ProfileHeader;
use crate::widgets::LinkRow;
use crate::{NoArgs, image, invoke};

/// Someone who may tell me about a person.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Friend {
    /// My name for them.
    name: String,
    /// Their devices. Each answers for itself.
    keys: Vec<Key>,
    /// Only a contact can be asked. A device of mine, or someone I have
    /// since deleted, may have told me something too.
    is_contact: bool,
}

impl Friend {
    fn contact(row: ContactRow) -> Self {
        Friend {
            name: match row.hint {
                Some(hint) => format!("{} ({hint})", row.petname),
                None => row.petname,
            },
            keys: row.keys,
            is_contact: true,
        }
    }

    pub(super) fn title(&self) -> String {
        format!("what {} says", self.name)
    }
}

/// What one friend told me about a person, over all their devices.
#[derive(PartialEq, Debug)]
struct Words {
    name: Option<String>,
    /// Whose photo they share, and which of their devices has it.
    photo: Option<(Key, Key)>,
    /// The records of the person they hold.
    held: Vec<String>,
}

/// `None` when they have told me nothing.
fn words_of(friend: &Friend, lenses: &[FriendLens]) -> Option<Words> {
    let told: Vec<&FriendLens> = lenses
        .iter()
        .filter(|lens| friend.keys.contains(&lens.key))
        .collect();
    (!told.is_empty()).then(|| Words {
        name: told.iter().find_map(|lens| lens.vouched_name.clone()),
        photo: told
            .iter()
            .find_map(|lens| Some((lens.avatar_of.clone()?, lens.key.clone()))),
        held: told.iter().flat_map(|lens| lens.held.clone()).collect(),
    })
}

/// The friends who told me something, and those who have not: every other
/// contact.
fn sorted(page: &PersonPage, contacts: Vec<ContactRow>) -> (Vec<Friend>, Vec<Friend>) {
    let themself = page.person.as_ref().map(|person| person.id.as_str());
    let (mut told, silent): (Vec<Friend>, Vec<Friend>) = contacts
        .into_iter()
        .filter(|row| Some(row.id.as_str()) != themself)
        .map(Friend::contact)
        .partition(|friend| words_of(friend, &page.friends).is_some());
    for lens in &page.friends {
        if !told.iter().any(|friend| friend.keys.contains(&lens.key)) {
            told.push(Friend {
                name: lens.petname.clone(),
                keys: vec![lens.key.clone()],
                is_contact: false,
            });
        }
    }
    (told, silent)
}

/// My contacts, once read.
fn contacts(shell: Shell) -> RwSignal<Option<Vec<ContactRow>>> {
    let contacts = RwSignal::new(None);
    spawn_local(async move {
        match invoke::invoke::<AppState>("app_state", &NoArgs {}).await {
            Ok(state) => {
                let _ = contacts.try_set(Some(state.contacts));
            }
            Err(e) => shell.err.run((e,)),
        }
    });
    contacts
}

/// Who has told me something about them, and the way to ask someone else.
#[component]
pub(super) fn Heard(page: PersonPage, loaded: Loaded) -> impl IntoView {
    let contacts = contacts(loaded.shell);
    view! {
        <h3>"what friends tell you"</h3>
        {move || {
            let (told, silent) = sorted(&page, contacts.get()?);
            Some(
                view! {
                    {told
                        .is_empty()
                        .then(|| {
                            view! {
                                <div class="dim">"nobody has told you anything about them yet"</div>
                            }
                        })}
                    {told
                        .into_iter()
                        .map(|friend| {
                            let said = match words_of(&friend, &page.friends) {
                                Some(Words { name: Some(name), .. }) => {
                                    format!("\u{201c}{name}\u{201d}")
                                }
                                Some(Words { photo: Some(_), .. }) => "a photo".to_string(),
                                _ => String::new(),
                            };
                            view! {
                                <LinkRow
                                    name=friend.name.clone()
                                    detail=said
                                    press=move || {
                                        loaded.open_section(Section::Friend(friend.clone()))
                                    }
                                />
                            }
                        })
                        .collect::<Vec<_>>()}
                    {(!silent.is_empty())
                        .then(|| {
                            view! {
                                <LinkRow
                                    name="ask a friend"
                                    press=move || loaded.open_section(Section::AskFriend)
                                />
                            }
                        })}
                },
            )
        }}
    }
}

/// Choose whom to ask. Choosing asks nothing yet.
#[component]
pub(super) fn AskFriend(page: PersonPage, loaded: Loaded) -> impl IntoView {
    let contacts = contacts(loaded.shell);
    move || {
        let (_, silent) = sorted(&page, contacts.get()?);
        Some(
            silent
                .into_iter()
                .map(|friend| {
                    view! {
                        <LinkRow
                            name=friend.name.clone()
                            press=move || loaded.open_section(Section::Friend(friend.clone()))
                        />
                    }
                })
                .collect::<Vec<_>>(),
        )
    }
}

/// The person as one friend describes them.
#[component]
pub(super) fn FriendSays(friend: Friend, page: PersonPage, loaded: Loaded) -> impl IntoView {
    let shell = loaded.shell;
    let words = words_of(&friend, &page.friends);
    let told = words.is_some();
    let Friend {
        name: asked,
        keys,
        is_contact,
    } = friend;

    let photo = RwSignal::new(None::<String>);
    if let Some((subject, friend)) = words.as_ref().and_then(|words| words.photo.clone()) {
        spawn_local(async move {
            #[derive(Serialize)]
            struct Args {
                subject: Key,
                friend: Key,
            }
            let args = Args { subject, friend };
            if let Ok(Some(b64)) = invoke::invoke::<Option<String>>("friend_avatar", &args).await {
                let _ = photo.try_set(Some(image::data_url(&b64)));
            }
        });
    }

    let about: Vec<Key> = page.devices.iter().map(|card| card.key.clone()).collect();
    let asking = RwSignal::new(false);
    // Asked just now, and nothing came of it. Not kept: an answer is, and
    // no answer may be a different one tomorrow.
    let silence = RwSignal::new(None::<String>);
    let ask = {
        let name = asked.clone();
        move |_| {
            let (name, keys, about) = (name.clone(), keys.clone(), about.clone());
            asking.set(true);
            silence.set(None);
            spawn_local(async move {
                let outcome = ask(&keys, &about).await;
                if asking.try_set(false).is_some() {
                    return; // the page has been left
                }
                match outcome {
                    Ok(Asked::Answered) => loaded.load().await,
                    Ok(Asked::Nothing) => silence.set(Some(format!(
                        "{name} had no answer: they may not know them, or not want to say",
                    ))),
                    Ok(Asked::Unreachable) => {
                        silence.set(Some(format!("{name} can't be reached right now")))
                    }
                    Err(e) => shell.err.run((e,)),
                }
            });
        }
    };

    view! {
        {match words {
            None => {
                view! {
                    <div class="dim">{format!("{asked} hasn't told you anything about them")}</div>
                }
                    .into_any()
            }
            Some(Words { name: None, photo: None, held }) => {
                view! {
                    <div class="dim">
                        {format!("{asked} knows them, but shares no name or photo")}
                    </div>
                    <Held held=held />
                }
                    .into_any()
            }
            Some(Words { name, held, .. }) => {
                view! {
                    <div class="panel">
                        <ProfileHeader
                            photo=photo
                            name=name.unwrap_or_else(|| "(no name shared)".to_string())
                            line=Some(format!("in {asked}'s words"))
                            edit=None
                        />
                    </div>
                    <div class="dim">
                        {format!("to you they are \u{201c}{}\u{201d}", page.label)}
                    </div>
                    <Held held=held />
                }
                    .into_any()
            }
        }}
        {move || silence.get().map(|line| view! { <div class="wild">{line}</div> })}
        {is_contact
            .then(|| {
                let label = match told {
                    true => "ask again".to_string(),
                    false => format!("ask {asked}"),
                };
                view! {
                    <button class="secondary" disabled=move || asking.get() on:click=ask>
                        {move || if asking.get() { "asking…".to_string() } else { label.clone() }}
                    </button>
                    <div class="dim">
                        {format!("only {asked} is asked, and will know that you did")}
                    </div>
                }
            })}
    }
}

#[component]
fn Held(held: Vec<String>) -> impl IntoView {
    held.into_iter()
        .map(|line| view! { <div class="dim">{line}</div> })
        .collect::<Vec<_>>()
}

enum Asked {
    Answered,
    /// Reached, and had nothing. Not knowing and not saying look alike.
    Nothing,
    Unreachable,
}

/// Ask a friend about the person with the keys `about`: one of the friend's
/// devices after the other, until one answers.
async fn ask(devices: &[Key], about: &[Key]) -> Result<Asked, String> {
    #[derive(Serialize)]
    struct Args<'a> {
        keys: &'a [Key],
        friend: &'a Key,
    }
    let mut asked = Asked::Unreachable;
    for friend in devices {
        let args = Args {
            keys: about,
            friend,
        };
        let report = invoke::invoke::<WhoIsReport>("ask_friend", &args).await?;
        if report.answers > 0 {
            return Ok(Asked::Answered);
        }
        if report.asked > report.unreachable {
            asked = Asked::Nothing;
        }
    }
    Ok(asked)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
    use zink_app_dto::{FriendLens, Key};

    use super::{Friend, Words, words_of};

    wasm_bindgen_test_configure!(run_in_browser);

    fn lens(key: &str, name: Option<&str>, photo: bool) -> FriendLens {
        FriendLens {
            petname: "carol".to_string(),
            key: Key(key.to_string()),
            vouched_name: name.map(str::to_string),
            avatar_of: photo.then(|| Key("bob".to_string())),
            held: vec![format!("held by {key}")],
        }
    }

    #[wasm_bindgen_test]
    fn words_of__should_join_a_friends_devices_and_leave_others_out() {
        // Given
        let carol = Friend {
            name: "carol".to_string(),
            keys: vec![Key("phone".to_string()), Key("laptop".to_string())],
            is_contact: true,
        };
        let lenses = [
            lens("dave", Some("bobby"), true),
            lens("phone", None, true),
            lens("laptop", Some("bob"), false),
        ];

        // When
        let words = words_of(&carol, &lenses);
        let before_she_answered = words_of(&carol, &lenses[..1]);

        // Then
        assert_eq!(
            words,
            Some(Words {
                name: Some("bob".to_string()),
                photo: Some((Key("bob".to_string()), Key("phone".to_string()))),
                held: vec!["held by phone".to_string(), "held by laptop".to_string()],
            })
        );
        assert_eq!(before_she_answered, None);
    }
}
