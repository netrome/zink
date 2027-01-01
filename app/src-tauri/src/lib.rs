//! zink phone/desktop app (Tauri): the Tauri shell over the shared command
//! layer (`zink-app-commands`). Everything a command *does* lives there;
//! this file holds what is Tauri's — the edge (events, notifications,
//! where the key file is), one forwarding `#[tauri::command]` per command,
//! diagnostics, and startup.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once, OnceLock};

use tauri::{AppHandle, Emitter, Manager, State};
use zink_app_commands::{Commands, Emit, Locate, Notice, Notify};
use zink_app_dto::{
    AddPreview, AppState, Conversation, ConversationMembers, Diagnostics, Inbox, Key,
    MailboxAnswers, Message, OutgoingImage, PersonPage, PersonRef, QrPayload, RecordPreview,
    SiblingOffer, SubjectAsk, UnknownMember, WhoIsReport,
};

mod diagnostics;
#[cfg(target_os = "android")]
mod notifications;
#[cfg(target_os = "android")]
mod wake;

/// The command layer as this shell runs it — managed Tauri state.
type Shared = Arc<Commands<AppEdge>>;

/// The one command layer of this process, and its edge. On Android two
/// things can start the process — the user opening the app, and a push
/// wake with no Activity (`wake.rs`) — and whichever comes second must
/// find the client the first one opened: two clients would be two
/// endpoints racing over one store.
struct Process {
    commands: Shared,
    edge: AppEdge,
}

static PROCESS: OnceLock<Process> = OnceLock::new();

/// The conversation of a tapped notification, until the UI takes it: the
/// tap may be what starts the app.
static TAPPED_CHAT: Mutex<Option<String>> = Mutex::new(None);

/// A notification about `conversation` was tapped. Android only: the
/// desktop's plugin does not report taps.
#[cfg(target_os = "android")]
fn chat_tapped(conversation: String) {
    *TAPPED_CHAT.lock().expect("tapped chat lock") = Some(conversation);
    if let Some(app) = PROCESS.get().and_then(|process| process.edge.0.app.get()) {
        let _ = app.emit("chat-tapped", ());
    }
}

/// The process's command layer, created on first call. `data_dir` is the
/// app data dir; both starters resolve the same one.
fn process(data_dir: PathBuf) -> &'static Process {
    PROCESS.get_or_init(|| {
        let edge = AppEdge(Arc::new(EdgeState {
            data_dir,
            app: OnceLock::new(),
            unshown: Mutex::default(),
        }));
        let commands = Arc::new(Commands::new(edge.clone()));
        // Before the client can open and register: a register without the
        // wake URL would clear the one the relays hold.
        #[cfg(target_os = "android")]
        wake::restore_wake_url(&commands, &edge.0.data_dir);
        Process { commands, edge }
    })
}

/// What the shared commands need from the platform. Works with or without
/// the Tauri app: a push wake runs the commands before any app exists.
#[derive(Clone)]
struct AppEdge(Arc<EdgeState>);

struct EdgeState {
    data_dir: PathBuf,
    /// The Tauri app, once it has started in this process.
    app: OnceLock<AppHandle>,
    /// Notifications raised while no app was there to show them. A push
    /// wake hands them to Kotlin to post.
    unshown: Mutex<Vec<Notice>>,
}

impl AppEdge {
    /// The Tauri app started: events and notifications go through it from
    /// here on, starting with any notification nothing has shown yet.
    fn attach(&self, app: AppHandle) {
        let _ = self.0.app.set(app);
        for notice in self.take_unshown() {
            self.notify(notice);
        }
    }

    fn take_unshown(&self) -> Vec<Notice> {
        std::mem::take(&mut *self.0.unshown.lock().expect("unshown lock"))
    }
}

impl Emit for AppEdge {
    fn new_messages(&self, count: usize) {
        if let Some(app) = self.0.app.get() {
            let _ = app.emit("new-messages", count);
        }
    }

    fn presence_changed(&self) {
        if let Some(app) = self.0.app.get() {
            let _ = app.emit("presence", ());
        }
    }
}

impl Notify for AppEdge {
    fn watching(&self) -> bool {
        self.0
            .app
            .get()
            .and_then(|app| app.get_webview_window("main"))
            .and_then(|window| window.is_focused().ok())
            .unwrap_or(false)
    }

    fn notify(&self, notice: Notice) {
        let Some(app) = self.0.app.get() else {
            self.0.unshown.lock().expect("unshown lock").push(notice);
            return;
        };
        show(app, notice);
    }
}

#[cfg(target_os = "android")]
fn show(_app: &AppHandle, notice: Notice) {
    notifications::post(&notice);
}

#[cfg(not(target_os = "android"))]
fn show(app: &AppHandle, notice: Notice) {
    use tauri_plugin_notification::NotificationExt;
    let Notice { title, body, .. } = notice;
    let _ = app.notification().builder().title(title).body(body).show();
}

impl Locate for AppEdge {
    /// `device.key` in the app data dir; client state sits beside it.
    fn key_location(&self) -> Result<String, String> {
        let data_dir = &self.0.data_dir;
        std::fs::create_dir_all(data_dir).map_err(|e| format!("create data dir: {e}"))?;
        Ok(data_dir.join("device.key").to_string_lossy().into_owned())
    }
}

/// iroh's reqwest is built in "no provider" rustls mode: the process must
/// install a default crypto provider before any client is built or it
/// panics (aborts on mobile). Ring to match what iroh already links. A
/// provider already installed (by the process's other starter) is the one
/// wanted, so that answer is ignored.
fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// C4c-i heartbeat: a Dozed/frozen process can't beat, so gaps between
/// these lines — and `late_ms` spikes — are the freeze detector the
/// overnight diagnosis reads.
fn spawn_heartbeat() {
    tauri::async_runtime::spawn(async {
        let mut beat = 0u64;
        let mut last = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            beat += 1;
            let late_ms = last.elapsed().as_millis().saturating_sub(60_000) as u64;
            last = std::time::Instant::now();
            tracing::info!(beat, late_ms, "heartbeat");
        }
    });
}

// One forwarder per command: Tauri's argument and return handling, nothing
// else. Each command's contract is documented on its `Commands` method.

#[tauri::command]
async fn app_state(commands: State<'_, Shared>) -> Result<AppState, String> {
    commands.app_state().await
}

#[tauri::command]
async fn online(commands: State<'_, Shared>) -> Result<Vec<Key>, String> {
    commands.online().await
}

#[tauri::command]
async fn set_foreground(commands: State<'_, Shared>, foreground: bool) -> Result<(), String> {
    commands.set_foreground(foreground).await
}

#[tauri::command]
async fn set_presence(commands: State<'_, Shared>, enabled: bool) -> Result<(), String> {
    commands.set_presence(enabled).await
}

#[tauri::command]
async fn vouch(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.vouch(key).await
}

#[tauri::command]
async fn unvouch(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.unvouch(key).await
}

#[tauri::command]
async fn repudiate_key(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.repudiate_key(key).await
}

#[tauri::command]
async fn unrecognize_device(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.unrecognize_device(key).await
}

#[tauri::command]
async fn inspect_record(
    commands: State<'_, Shared>,
    payload: String,
) -> Result<RecordPreview, String> {
    commands.inspect_record(payload).await
}

#[tauri::command]
async fn recognize_device(commands: State<'_, Shared>, payload: String) -> Result<String, String> {
    commands.recognize_device(payload).await
}

#[tauri::command]
async fn introduce_devices(
    commands: State<'_, Shared>,
    conversation: String,
) -> Result<(), String> {
    commands.introduce_devices(conversation).await
}

#[tauri::command(rename_all = "snake_case")]
async fn set_profile(
    commands: State<'_, Shared>,
    name: String,
    relays: Vec<String>,
    device_label: Option<String>,
) -> Result<QrPayload, String> {
    commands.set_profile(name, relays, device_label).await
}

#[tauri::command(rename_all = "snake_case")]
async fn add_contact(
    commands: State<'_, Shared>,
    payload: String,
    petname: Option<String>,
    device_of: Option<String>,
) -> Result<PersonRef, String> {
    commands.add_contact(payload, petname, device_of).await
}

#[tauri::command]
async fn preview_contact(
    commands: State<'_, Shared>,
    payload: String,
    petname: Option<String>,
) -> Result<AddPreview, String> {
    commands.preview_contact(payload, petname).await
}

#[tauri::command]
async fn request_mailboxes(
    commands: State<'_, Shared>,
    payload: String,
) -> Result<MailboxAnswers, String> {
    commands.request_mailboxes(payload).await
}

#[tauri::command]
async fn update_contact(commands: State<'_, Shared>, payload: String) -> Result<String, String> {
    commands.update_contact(payload).await
}

#[tauri::command]
async fn rename_contact(
    commands: State<'_, Shared>,
    key: String,
    new: String,
) -> Result<(), String> {
    commands.rename_contact(key, new).await
}

#[tauri::command]
async fn set_local_avatar(
    commands: State<'_, Shared>,
    key: String,
    image: String,
) -> Result<(), String> {
    commands.set_local_avatar(key, image).await
}

#[tauri::command]
async fn clear_local_avatar(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.clear_local_avatar(key).await
}

#[tauri::command]
async fn share_avatar(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.share_avatar(key).await
}

#[tauri::command]
async fn unshare_avatar(commands: State<'_, Shared>, key: String) -> Result<(), String> {
    commands.unshare_avatar(key).await
}

#[tauri::command]
async fn friend_avatar(
    commands: State<'_, Shared>,
    subject: String,
    friend: String,
) -> Result<Option<String>, String> {
    commands.friend_avatar(subject, friend).await
}

#[tauri::command]
async fn person_page(commands: State<'_, Shared>, id: String) -> Result<PersonPage, String> {
    commands.person_page(id).await
}

#[tauri::command]
async fn key_page(commands: State<'_, Shared>, key: String) -> Result<PersonPage, String> {
    commands.key_page(key).await
}

#[tauri::command]
async fn page_refresh(commands: State<'_, Shared>, keys: Vec<String>) -> Result<bool, String> {
    commands.page_refresh(keys).await
}

#[tauri::command]
async fn ask_friend(
    commands: State<'_, Shared>,
    keys: Vec<String>,
    friend: String,
) -> Result<WhoIsReport, String> {
    commands.ask_friend(keys, friend).await
}

#[tauri::command]
async fn delete_person(commands: State<'_, Shared>, id: String) -> Result<(), String> {
    commands.delete_person(id).await
}

#[tauri::command]
async fn rename_person(commands: State<'_, Shared>, id: String, new: String) -> Result<(), String> {
    commands.rename_person(id, new).await
}

#[tauri::command]
async fn merge_persons(
    commands: State<'_, Shared>,
    into: String,
    from: String,
) -> Result<(), String> {
    commands.merge_persons(into, from).await
}

#[tauri::command]
async fn split_person(commands: State<'_, Shared>, member: String) -> Result<String, String> {
    commands.split_person(member).await
}

#[tauri::command]
async fn set_relay_override(
    commands: State<'_, Shared>,
    key: String,
    relays: Vec<String>,
) -> Result<(), String> {
    commands.set_relay_override(key, relays).await
}

#[tauri::command]
async fn conversations(commands: State<'_, Shared>) -> Result<Inbox, String> {
    commands.conversations().await
}

#[tauri::command]
async fn conversation_members(
    commands: State<'_, Shared>,
    conversation: String,
) -> Result<ConversationMembers, String> {
    commands.conversation_members(conversation).await
}

#[tauri::command]
async fn name_conversation(
    commands: State<'_, Shared>,
    conversation: String,
    name: String,
) -> Result<(), String> {
    commands.name_conversation(conversation, name).await
}

#[tauri::command]
async fn person_conversations(
    commands: State<'_, Shared>,
    id: String,
) -> Result<Vec<Conversation>, String> {
    commands.person_conversations(id).await
}

#[tauri::command]
async fn conversations_with(
    commands: State<'_, Shared>,
    to: Vec<String>,
) -> Result<Vec<Conversation>, String> {
    commands.conversations_with(to).await
}

#[tauri::command]
async fn messages(
    commands: State<'_, Shared>,
    conversation: String,
    unattached: bool,
) -> Result<Vec<Message>, String> {
    commands.messages(conversation, unattached).await
}

#[tauri::command]
async fn fetch_blob(
    commands: State<'_, Shared>,
    conversation: String,
    message: String,
    hash: String,
) -> Result<String, String> {
    commands.fetch_blob(conversation, message, hash).await
}

#[tauri::command]
async fn react(
    commands: State<'_, Shared>,
    conversation: String,
    message: String,
    emoji: String,
    remove: bool,
) -> Result<(), String> {
    commands.react(conversation, message, emoji, remove).await
}

#[tauri::command]
async fn send_message(
    commands: State<'_, Shared>,
    conversation: Option<String>,
    to: Option<Vec<String>>,
    add: Option<Vec<String>>,
    text: String,
    image: Option<OutgoingImage>,
) -> Result<String, String> {
    commands
        .send_message(conversation, to, add, text, image)
        .await
}

#[tauri::command]
async fn set_avatar(commands: State<'_, Shared>, image: String) -> Result<usize, String> {
    commands.set_avatar(image).await
}

#[tauri::command]
async fn avatar(commands: State<'_, Shared>, subject: String) -> Result<Option<String>, String> {
    commands.avatar(subject).await
}

#[tauri::command]
async fn unknown_members(
    commands: State<'_, Shared>,
    conversation: String,
) -> Result<Vec<UnknownMember>, String> {
    commands.unknown_members(conversation).await
}

/// The conversation whose notification was tapped, once.
#[tauri::command]
fn take_tapped_chat() -> Option<String> {
    TAPPED_CHAT.lock().expect("tapped chat lock").take()
}

/// Not a shared command: the log and the wakes are this shell's own files.
#[tauri::command]
async fn read_diagnostics(app: AppHandle) -> Result<Diagnostics, String> {
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(diagnostics::read(&data_dir))
}

#[tauri::command]
async fn dismiss(commands: State<'_, Shared>, subject: String) -> Result<(), String> {
    commands.dismiss(subject).await
}

#[tauri::command]
async fn who_is(commands: State<'_, Shared>, subject: String) -> Result<WhoIsReport, String> {
    commands.who_is(subject).await
}

#[tauri::command]
async fn ask_subject(commands: State<'_, Shared>, subject: String) -> Result<SubjectAsk, String> {
    commands.ask_subject(subject).await
}

#[tauri::command]
async fn lens_offers(commands: State<'_, Shared>) -> Result<Vec<SiblingOffer>, String> {
    commands.lens_offers().await
}

#[tauri::command(rename_all = "snake_case")]
async fn accept_offer(
    commands: State<'_, Shared>,
    subject: String,
    device_of: Option<String>,
) -> Result<PersonRef, String> {
    commands.accept_offer(subject, device_of).await
}

#[tauri::command]
async fn decline_offer(commands: State<'_, Shared>, subject: String) -> Result<(), String> {
    commands.decline_offer(subject).await
}

#[tauri::command]
async fn refresh(commands: State<'_, Shared>) -> Result<usize, String> {
    commands.refresh().await
}

/// Tracing to stderr (the `cargo tauri dev` terminal) AND a size-capped
/// file in the app data dir (C4c-i): on Android stderr goes nowhere, and
/// the background-delivery diagnosis reads this file the morning after —
/// the subscription loop's lifecycle lines are the whole point.
///
/// Once per process: the app and a push wake both ask for it.
fn init_diagnostics(data_dir: &Path) {
    static INIT: Once = Once::new();
    INIT.call_once(|| install_diagnostics(data_dir));
}

fn install_diagnostics(data_dir: &Path) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    // The reconnect-backoff lines are debug-level in zink-client.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,zink_client=debug"));
    let stderr = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let file = Some(data_dir).and_then(|dir| {
        std::fs::create_dir_all(dir).ok()?;
        let path = dir.join(diagnostics::LOG_FILE);
        // Dumb rotation: one predecessor kept, nothing unbounded.
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 5 * 1024 * 1024) {
            let _ = std::fs::rename(&path, dir.join("diag.log.1"));
        }
        let file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        Some(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file)),
        )
    });
    tracing_subscriber::registry()
        .with(filter)
        .with(stderr)
        .with(file)
        .try_init()
        .ok();
    // A fresh line per process: a "process start" followed by "push wake"
    // and no heartbeats is a process a push started and Android froze
    // again.
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "process start");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_crypto_provider();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .setup(|_app| {
            let data_dir = _app.path().app_data_dir()?;
            init_diagnostics(&data_dir);
            let process = process(data_dir);
            process.edge.attach(_app.handle().clone());
            _app.manage(process.commands.clone());
            spawn_heartbeat();
            // Android 13+ gates notifications behind a runtime permission;
            // ask once at startup, off the main thread (it shows a dialog).
            #[cfg(mobile)]
            {
                use tauri_plugin_notification::NotificationExt;
                let handle = _app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let _ = handle.notification().request_permission();
                });
            }
            Ok(())
        });
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    builder
        .invoke_handler(tauri::generate_handler![
            app_state,
            online,
            set_foreground,
            set_presence,
            set_profile,
            add_contact,
            preview_contact,
            request_mailboxes,
            update_contact,
            rename_contact,
            set_relay_override,
            set_local_avatar,
            clear_local_avatar,
            share_avatar,
            unshare_avatar,
            friend_avatar,
            lens_offers,
            accept_offer,
            decline_offer,
            person_page,
            key_page,
            page_refresh,
            ask_friend,
            ask_subject,
            delete_person,
            rename_person,
            merge_persons,
            split_person,
            conversations,
            conversations_with,
            conversation_members,
            person_conversations,
            name_conversation,
            messages,
            send_message,
            react,
            fetch_blob,
            refresh,
            who_is,
            set_avatar,
            avatar,
            unknown_members,
            inspect_record,
            recognize_device,
            introduce_devices,
            vouch,
            unvouch,
            repudiate_key,
            unrecognize_device,
            dismiss,
            read_diagnostics,
            take_tapped_chat
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application")
}
