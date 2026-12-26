//! The push wake (project 14): FCM starts `WakeService` with no Activity
//! and no webview, and it calls in here to drain the mailboxes and learn
//! which notifications to post.
//!
//! The wake uses the process's one command layer (`crate::process`), so it
//! finds the client already open when the app is running, and the app
//! finds it open when the user arrives mid-wake.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::Duration;

use jni::JNIEnv;
use jni::objects::{JObject, JString};
use jni::sys::jstring;

/// How long one wake may spend opening the client and draining. Android
/// allows a high-priority push some 10 to 20 seconds before it may freeze
/// the process again; answering inside that is the point.
const WAKE_BUDGET: Duration = Duration::from_secs(15);

/// What a wake did, as `WakeService` reads it.
struct WakeReport {
    /// Messages drained, or why the wake failed.
    outcome: Result<usize, String>,
    /// Whether the Tauri app was already running in this process.
    app_running: bool,
    /// Notifications for Kotlin to post, as (title, body). Empty when the
    /// app is running: it shows its own.
    notifications: Vec<(String, String)>,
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
            .map(|(title, body)| serde_json::json!({ "title": title, "body": body }))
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
    crate::install_crypto_provider();
    crate::init_diagnostics(&data_dir);
    let process = crate::process(data_dir);
    let app_running = process.edge.0.app.get().is_some();
    tracing::info!(app_running, "push wake");
    let outcome = tauri::async_runtime::block_on(async {
        match tokio::time::timeout(WAKE_BUDGET, process.commands.wake()).await {
            Ok(outcome) => outcome,
            Err(_) => Err(format!("not drained within {WAKE_BUDGET:?}")),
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
