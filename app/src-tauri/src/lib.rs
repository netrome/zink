//! zink phone/desktop app (Tauri): the Tauri shell over the shared command
//! layer (`zink-app-commands`). Everything a command *does* lives there;
//! this file holds what is Tauri's — the edge (events, notifications,
//! where the key file is), one forwarding `#[tauri::command]` per command,
//! diagnostics, and startup.

use tauri::{AppHandle, Emitter, Manager, State};
use zink_app_commands::{Commands, Emit, Locate, Notify};
use zink_app_dto::{
    AddPreview, AppState, Conversation, ConversationMembers, Inbox, Key, MailboxAnswers, Message,
    OutgoingImage, PersonPage, QrPayload, RecordPreview, SiblingOffer, SubjectAsk, UnknownMember,
    WhoIsReport,
};

/// The command layer as this shell runs it — managed Tauri state, created
/// in `setup`.
type Shared = Commands<TauriEdge>;

/// What the shared commands need from Tauri.
#[derive(Clone)]
struct TauriEdge(AppHandle);

impl Emit for TauriEdge {
    fn new_messages(&self, count: usize) {
        let _ = self.0.emit("new-messages", count);
    }

    fn presence_changed(&self) {
        let _ = self.0.emit("presence", ());
    }
}

impl Notify for TauriEdge {
    fn watching(&self) -> bool {
        self.0
            .get_webview_window("main")
            .and_then(|window| window.is_focused().ok())
            .unwrap_or(false)
    }

    fn notify(&self, title: String, body: String) {
        use tauri_plugin_notification::NotificationExt;
        let _ = self
            .0
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show();
    }
}

impl Locate for TauriEdge {
    /// `device.key` in the app data dir; client state sits beside it.
    fn key_location(&self) -> Result<String, String> {
        let data_dir = self
            .0
            .path()
            .app_data_dir()
            .map_err(|e| format!("app data dir: {e}"))?;
        std::fs::create_dir_all(&data_dir).map_err(|e| format!("create data dir: {e}"))?;
        Ok(data_dir.join("device.key").to_string_lossy().into_owned())
    }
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
async fn vouch(commands: State<'_, Shared>, petname: String) -> Result<(), String> {
    commands.vouch(petname).await
}

#[tauri::command]
async fn unvouch(commands: State<'_, Shared>, petname: String) -> Result<(), String> {
    commands.unvouch(petname).await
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

#[tauri::command]
async fn add_contact(
    commands: State<'_, Shared>,
    payload: String,
    petname: Option<String>,
) -> Result<String, String> {
    commands.add_contact(payload, petname).await
}

#[tauri::command]
async fn preview_contact(
    commands: State<'_, Shared>,
    payload: String,
) -> Result<AddPreview, String> {
    commands.preview_contact(payload).await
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
    current: String,
    new: String,
) -> Result<(), String> {
    commands.rename_contact(current, new).await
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
    petname: String,
    relays: Vec<String>,
) -> Result<(), String> {
    commands.set_relay_override(petname, relays).await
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
) -> Result<Vec<Message>, String> {
    commands.messages(conversation).await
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

#[tauri::command]
async fn accept_offer(commands: State<'_, Shared>, subject: String) -> Result<String, String> {
    commands.accept_offer(subject).await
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
fn init_diagnostics(app: &AppHandle) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    // The reconnect-backoff lines are debug-level in zink-client.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,zink_client=debug"));
    let stderr = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let file = app.path().app_data_dir().ok().and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("diag.log");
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
    // A fresh line per process: a "process start" with no heartbeats and
    // no "subscription live" after it is the revived-but-idle signature
    // (START_STICKY restarts the service; nothing restarts the loops).
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "process start");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // iroh's reqwest is built in "no provider" rustls mode: the process must
    // install a default crypto provider before any client is built or it
    // panics (aborts on mobile). Ring to match what iroh already links.
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("install rustls crypto provider");

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .setup(|_app| {
            init_diagnostics(_app.handle());
            _app.manage(Commands::new(TauriEdge(_app.handle().clone())));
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
            dismiss
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application")
}
