//! The web shell (project 11 S6): the UI and the command layer in one wasm
//! module, in a browser tab. Where the Tauri shell answers `invoke` over
//! IPC from a native process, this one calls the same commands in-process
//! and supplies the browser's versions of what a shell owes them — events,
//! notifications, where the key lives — plus what only a browser needs:
//! one live instance per origin, and asking the browser to keep our data.

mod scan;

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Function, Object, Promise, Reflect};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Notification, NotificationPermission};
use zink_app_commands::{Commands, Emit, Locate, Notice, Notify};
use zink_app_dto::{Diagnostics, is_contact_code};
use zink_client::browser_keystore::{self, Persistence};

/// The database the device key lives in; client state is `zink.state`.
const KEY_DATABASE: &str = "zink";

/// The Web Locks name every instance of the app contends for.
const INSTANCE_LOCK: &str = "zink-instance";

type Handler = Rc<RefCell<dyn FnMut(JsValue)>>;

thread_local! {
    /// The command layer, for the page's lifetime. Thread-local because a
    /// tab is one thread and the client inside holds its endpoint.
    static COMMANDS: Rc<Commands<WebEdge>> = Rc::new(Commands::new(WebEdge));
    /// What the UI registered for `new-messages` (`invoke::on_event`).
    static ON_NEW_MESSAGES: RefCell<Vec<Handler>> = RefCell::default();
    /// What the UI registered for `presence`.
    static ON_PRESENCE: RefCell<Vec<Handler>> = RefCell::default();
    /// The conversation of a tapped notification, until the UI takes it.
    static TAPPED_CHAT: RefCell<Option<String>> = RefCell::default();
}

/// The page's side of the service worker, which keeps the app startable
/// offline and shows its notifications (`app/web/sw.js`).
mod boot {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(module = "/src/web/boot.js")]
    extern "C" {
        pub async fn use_latest_version();
        pub fn notify(title: &str, body: &str, chat: &str) -> js_sys::Promise;
        pub fn on_chat_tapped(handler: &js_sys::Function);
    }
}

/// Make sure this page runs the newest version of the app the browser has
/// downloaded. If a newer one was waiting, the page reloads into it and
/// this does not return; call it before anything else starts.
pub async fn use_latest_version() {
    boot::use_latest_version().await;
}

/// Run a command by name, in-process. Arguments and result cross as JSON
/// values, the shapes Tauri's IPC carries.
pub async fn dispatch(command: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
    // The one Tauri plugin the UI calls is the camera scanner; a browser
    // has its own camera, behind the same command names.
    if let Some(operation) = command.strip_prefix("plugin:barcode-scanner|") {
        return scan::answer(operation).await;
    }
    // The native shell reads its files for this. A browser has no log file,
    // and nothing wakes the app there.
    if command == "read_diagnostics" {
        return serde_json::to_value(Diagnostics::default()).map_err(|e| e.to_string());
    }
    if command == "take_tapped_chat" {
        let chat = TAPPED_CHAT.take().or_else(|| take_fragment(chat_in));
        return serde_json::to_value(chat).map_err(|e| e.to_string());
    }
    let commands = COMMANDS.with(Rc::clone);
    commands.dispatch(command, args).await
}

/// The code of the invite link this page was opened by, if it was
/// (`https://<app>/#ZINK:…`, `crate::invite`).
pub fn take_invite() -> Option<String> {
    take_fragment(invite_in)
}

/// What `read` finds in the address's fragment. Taking it clears it from
/// the address bar: the link has done its work, and should not do it again
/// on a reload or travel on in a copied address.
fn take_fragment(read: fn(&str) -> Option<String>) -> Option<String> {
    let window = web_sys::window()?;
    let location = window.location();
    let found = read(&location.hash().ok()?)?;
    let here = format!("{}{}", location.pathname().ok()?, location.search().ok()?);
    if let Ok(history) = window.history() {
        // The entry keeps its state: that is its place in `crate::nav`.
        let state = history.state().unwrap_or(JsValue::NULL);
        let _ = history.replace_state_with_url(&state, "", Some(&here));
    }
    Some(found)
}

/// The conversation id in an address's fragment (`#CHAT:<hex>`): how the
/// service worker opens the app on a chat (`app/web/sw.js`).
fn chat_in(fragment: &str) -> Option<String> {
    fragment.strip_prefix("#CHAT:").map(str::to_string)
}

/// The person's code in an address's fragment, if that is what it holds.
/// Routing only: the command layer parses and verifies the code.
fn invite_in(fragment: &str) -> Option<String> {
    let text = fragment.strip_prefix('#').unwrap_or(fragment);
    // A messenger may have escaped the colon on the link's way here.
    let text = js_sys::decode_uri_component(text).ok()?.as_string()?;
    is_contact_code(&text).then(|| text.trim().to_string())
}

/// Call `handler` whenever stored messages change.
pub fn on_new_messages(handler: impl FnMut(JsValue) + 'static) {
    ON_NEW_MESSAGES.with(|handlers| handlers.borrow_mut().push(Rc::new(RefCell::new(handler))));
}

/// Call `handler` whenever a contact comes online or goes.
pub fn on_presence(handler: impl FnMut(JsValue) + 'static) {
    ON_PRESENCE.with(|handlers| handlers.borrow_mut().push(Rc::new(RefCell::new(handler))));
}

/// Call `handler` whenever a notification about a chat is tapped.
pub fn on_chat_tapped(mut handler: impl FnMut(JsValue) + 'static) {
    let tapped: Closure<dyn FnMut(String)> = Closure::new(move |chat| {
        TAPPED_CHAT.replace(Some(chat));
        handler(JsValue::NULL);
    });
    boot::on_chat_tapped(tapped.as_ref().unchecked_ref());
    tapped.forget(); // lives as long as the page
}

/// What the shared commands need from a browser tab. Holds nothing: the
/// commands require an edge that is `Send`, and everything a tab offers is
/// reached through globals.
#[derive(Clone)]
struct WebEdge;

impl Emit for WebEdge {
    fn new_messages(&self, count: usize) {
        // Cloned out first: a handler re-renders, and may register more.
        let handlers: Vec<Handler> = ON_NEW_MESSAGES.with(|handlers| handlers.borrow().clone());
        for handler in handlers {
            (handler.borrow_mut())(JsValue::from(count as u32));
        }
    }

    fn presence_changed(&self) {
        let handlers: Vec<Handler> = ON_PRESENCE.with(|handlers| handlers.borrow().clone());
        for handler in handlers {
            (handler.borrow_mut())(JsValue::NULL);
        }
    }
}

impl Notify for WebEdge {
    fn watching(&self) -> bool {
        web_sys::window()
            .and_then(|window| window.document())
            .is_some_and(|document| document.has_focus().unwrap_or(false))
    }

    fn notify(&self, notice: Notice) {
        if Notification::permission() != NotificationPermission::Granted {
            return;
        }
        // Best-effort, like the port: the script logs a failure and the
        // promise it returns is let go.
        let _ = boot::notify(&notice.title, &notice.body, &notice.conversation);
    }
}

impl Locate for WebEdge {
    fn key_location(&self) -> Result<String, String> {
        Ok(KEY_DATABASE.to_string())
    }
}

/// Become the one live instance of the app in this origin, for as long as
/// the page lives. `false`: another tab or window already is — two would
/// be two endpoints with one key fighting over the home relay, and two
/// writers on one store, so this one must not open a client.
///
/// A browser without the Web Locks API cannot be guarded; it proceeds.
pub async fn hold_instance_lock() -> bool {
    let member = |object: &JsValue, name: &str| Reflect::get(object, &JsValue::from_str(name));
    let Some((locks, request)) = member(&js_sys::global(), "navigator")
        .and_then(|navigator| member(&navigator, "locks"))
        .ok()
        .filter(|locks| !locks.is_undefined())
        .and_then(|locks| {
            let request: Function = member(&locks, "request").ok()?.dyn_into().ok()?;
            Some((locks, request))
        })
    else {
        return true;
    };
    let options = Object::new();
    let _ = Reflect::set(&options, &"ifAvailable".into(), &JsValue::TRUE);
    let held = Promise::new(&mut |resolve, _reject| {
        // Called once with the lock, or with null when someone holds it.
        let granted = Closure::once_into_js(move |lock: JsValue| -> JsValue {
            let _ = resolve.call1(&JsValue::NULL, &JsValue::from_bool(!lock.is_null()));
            if lock.is_null() {
                JsValue::UNDEFINED
            } else {
                // The lock is held until this settles — which is never:
                // the browser releases it when the page goes away.
                Promise::new(&mut |_, _| {}).into()
            }
        });
        let _ = request.call3(&locks, &INSTANCE_LOCK.into(), &options, &granted);
    });
    JsFuture::from(held)
        .await
        .ok()
        .and_then(|held| held.as_bool())
        .unwrap_or(true)
}

/// Shown instead of the app when another instance holds the lock.
#[component]
pub fn OpenElsewhere() -> impl IntoView {
    view! {
        <main>
            <h3>"zink is open elsewhere"</h3>
            <p>
                "zink is already running in another tab or window of this browser. "
                "Close it there, then reload this page."
            </p>
        </main>
    }
}

/// This browser may evict the app's storage, the key included: what a user
/// should know, and can do. Renders nothing once it has promised not to.
#[component]
pub fn StorageNotice() -> impl IntoView {
    let storage = RwSignal::new(None::<Persistence>);
    let asked_storage = RwSignal::new(false);
    spawn_local(async move { storage.set(Some(browser_keystore::persistence().await)) });
    // The request may prompt, so it waits for a click.
    let keep = move |_| {
        spawn_local(async move {
            storage.set(Some(browser_keystore::request_persistence().await));
            asked_storage.set(true);
        });
    };
    view! {
        {move || match storage.get() {
            None | Some(Persistence::Granted) => None,
            Some(_) => {
                Some(
                    view! {
                        <div class="wild">
                            <p>
                                "This browser may delete zink's data when it runs low on space — "
                                "your identity included. Nothing can restore it."
                            </p>
                            {move || {
                                if asked_storage.get() {
                                    view! {
                                        <p class="dim">
                                            "The browser declined to protect it. Installing zink "
                                            "to your home screen usually changes that; the native "
                                            "app does not have this limit."
                                        </p>
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <button class="secondary" on:click=keep>
                                            "ask the browser to keep it"
                                        </button>
                                    }
                                        .into_any()
                                }
                            }}
                        </div>
                    },
                )
            }
        }}
    }
}

/// Browsers show no notification unasked. Renders nothing once allowed.
#[component]
pub fn NotificationSetting() -> impl IntoView {
    let notifications = RwSignal::new(Notification::permission());
    // The request prompts, so it waits for a click.
    let allow = move |_| {
        spawn_local(async move {
            if let Ok(asking) = Notification::request_permission() {
                let _ = JsFuture::from(asking).await;
            }
            notifications.set(Notification::permission());
        });
    };
    view! {
        {move || match notifications.get() {
            NotificationPermission::Default => {
                Some(
                    view! {
                        <h3>"notifications"</h3>
                        <div class="dim">"zink can only show them while it is open"</div>
                        <button class="secondary" on:click=allow>
                            "turn on notifications"
                        </button>
                    }
                        .into_any(),
                )
            }
            NotificationPermission::Denied => {
                Some(
                    view! {
                        <h3>"notifications"</h3>
                        <div class="dim">
                            "blocked for this site in the browser's settings"
                        </div>
                    }
                        .into_any(),
                )
            }
            _ => None,
        }}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::invite_in;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    fn invite_in__should_find_a_persons_code_escaped_or_not() {
        // Given
        let fragments = ["#ZINK:ABC234", "#ZINK%3AABC234", "#zink:abc234"];

        // When
        let codes = fragments.map(invite_in);

        // Then
        assert_eq!(
            codes,
            [
                Some("ZINK:ABC234".to_string()),
                Some("ZINK:ABC234".to_string()),
                Some("zink:abc234".to_string()),
            ]
        );
    }

    #[wasm_bindgen_test]
    fn invite_in__should_leave_any_other_fragment_alone() {
        // Given
        let fragments = ["", "#", "#chats", "#ZINK-RELAY:id@1.2.3.4:1", "#%E0%A4%A"];

        // When
        let codes = fragments.map(invite_in);

        // Then
        assert_eq!(codes, [None, None, None, None, None]);
    }
}
