//! The push wake (project 14, docs/design/push-wake.md): what Kotlin calls
//! into. FCM starts `WakeService` with no Activity and no webview, and it
//! calls `wake` to drain the mailboxes and learn which notifications to
//! post, then `settle` for the slower work. `PushRegistration` reports the
//! device's wake URL whenever the push token is known.
//!
//! All of it uses the process's one command layer (`crate::process`), so a
//! wake finds the client already open when the app is running, and the app
//! finds it open when the user arrives mid-wake.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use jni::JNIEnv;
use jni::objects::{JObject, JString};
use jni::sys::jstring;

use zink_app_commands::Notice;

use crate::Shared;

/// How long a wake may spend opening the client and draining before it
/// answers. Notifications are posted when it does.
const DRAIN_BUDGET: Duration = Duration::from_secs(10);

/// How long a wake may run in all, `settle` included. Android allows a
/// high-priority push some 20 seconds before it may freeze the process
/// again; this leaves a margin.
const WAKE_BUDGET: Duration = Duration::from_secs(18);

/// When the wake now in progress started, for `settle`'s share of the
/// budget.
static WAKE_STARTED: Mutex<Option<Instant>> = Mutex::new(None);

/// The file Kotlin keeps the device's wake URL in (`PushRegistration.kt`):
/// how a process started by a push knows the URL before it registers.
const WAKE_URL_FILE: &str = "wake-url";

/// Give `commands` the wake URL a previous run of the app stored, if any.
pub(crate) fn restore_wake_url(commands: &Shared, data_dir: &Path) {
    let Ok(stored) = std::fs::read_to_string(data_dir.join(WAKE_URL_FILE)) else {
        return; // no push token yet: nothing to be woken through
    };
    // The client is not open yet, so this only records the URL.
    let outcome =
        tauri::async_runtime::block_on(commands.set_wake_url(Some(stored.trim().to_string())));
    if let Err(error) = outcome {
        tracing::warn!(error, "stored wake url unusable");
    }
}

/// What a wake did, as `WakeService` reads it.
struct WakeReport {
    /// Messages drained, or why the wake failed.
    outcome: Result<usize, String>,
    /// Whether the Tauri app was already running in this process.
    app_running: bool,
    /// Notifications for Kotlin to post. Empty when the
    /// app is running: it shows its own.
    notifications: Vec<Notice>,
}

impl WakeReport {
    fn failed(error: String) -> Self {
        WakeReport {
            outcome: Err(error),
            app_running: false,
            notifications: Vec::new(),
        }
    }

    fn to_json(&self) -> String {
        let notifications: Vec<_> = self
            .notifications
            .iter()
            .map(|notice| {
                serde_json::json!({
                    "title": notice.title,
                    "body": notice.body,
                    "conversation": notice.conversation,
                })
            })
            .collect();
        serde_json::json!({
            "received": self.outcome.as_ref().ok(),
            "error": self.outcome.as_ref().err(),
            "app_running": self.app_running,
            "notifications": notifications,
        })
        .to_string()
    }
}

fn wake(data_dir: PathBuf) -> WakeReport {
    *WAKE_STARTED.lock().expect("wake started lock") = Some(Instant::now());
    crate::install_crypto_provider();
    crate::init_diagnostics(&data_dir);
    let process = crate::process(data_dir);
    let app_running = process.edge.0.app.get().is_some();
    tracing::info!(app_running, "push wake");
    let outcome = tauri::async_runtime::block_on(async {
        match tokio::time::timeout(DRAIN_BUDGET, process.commands.wake()).await {
            Ok(outcome) => outcome,
            Err(_) => Err(format!("not drained within {DRAIN_BUDGET:?}")),
        }
    });
    match &outcome {
        Ok(received) => tracing::info!(received, "push wake drained"),
        Err(error) => tracing::warn!(error, "push wake failed"),
    }
    WakeReport {
        outcome,
        app_running,
        notifications: process.edge.take_unshown(),
    }
}

/// The rest of a wake, after its notifications are up: heal what arrived,
/// for as long as the wake's budget lasts.
fn settle() {
    let Some(process) = crate::PROCESS.get() else {
        return;
    };
    let started = WAKE_STARTED.lock().expect("wake started lock").take();
    let left = started.map_or(Duration::ZERO, |started| {
        WAKE_BUDGET.saturating_sub(started.elapsed())
    });
    let settled = tauri::async_runtime::block_on(async {
        tokio::time::timeout(left, process.commands.settle())
            .await
            .is_ok()
    });
    tracing::info!(settled, "push wake settled");
}

/// `WakeService.wake(dataDir: String): String` — the report as JSON.
#[unsafe(no_mangle)]
pub extern "system" fn Java_se_blankfors_zink_WakeService_wake<'local>(
    mut env: JNIEnv<'local>,
    _service: JObject<'local>,
    data_dir: JString<'local>,
) -> jstring {
    let report = match env.get_string(&data_dir) {
        // A panic must not unwind into the JVM.
        Ok(data_dir) => catch_unwind(AssertUnwindSafe(|| {
            wake(PathBuf::from(String::from(data_dir)))
        }))
        .unwrap_or_else(|_| WakeReport::failed("the wake panicked".to_string())),
        Err(error) => WakeReport::failed(format!("data dir argument: {error}")),
    };
    env.new_string(report.to_json())
        .map(|json| json.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// `WakeService.settle()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_se_blankfors_zink_WakeService_settle<'local>(
    _env: JNIEnv<'local>,
    _service: JObject<'local>,
) {
    let _ = catch_unwind(settle);
}

/// `PushRegistration.wakeUrlChanged(dataDir: String, wakeUrl: String)`.
/// Called on the main thread, so the registering happens on the runtime.
#[unsafe(no_mangle)]
pub extern "system" fn Java_se_blankfors_zink_PushRegistration_wakeUrlChanged<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    data_dir: JString<'local>,
    wake_url: JString<'local>,
) {
    let (Ok(data_dir), Ok(wake_url)) = (
        env.get_string(&data_dir).map(String::from),
        env.get_string(&wake_url).map(String::from),
    ) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        crate::install_crypto_provider();
        let data_dir = PathBuf::from(data_dir);
        crate::init_diagnostics(&data_dir);
        let commands = crate::process(data_dir).commands.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(error) = commands.set_wake_url(Some(wake_url)).await {
                tracing::warn!(error, "wake url not set");
            }
        });
    }));
}
