//! Scanning a QR code with the camera, for any screen. The camera renders
//! *behind* the webview, so while it runs the page turns transparent (the
//! `scanning` class) and only [`ScanOverlay`] shows, with the way out.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::{NoArgs, invoke};

/// A screen's camera scan. Leaving the screen ends it.
#[derive(Clone, Copy)]
pub(crate) struct Scanner {
    scanning: RwSignal<bool>,
    got: Callback<(String,)>,
    err: Callback<(String,)>,
}

impl Scanner {
    /// `got` is handed what a code says; which codes make sense is the
    /// screen's to decide.
    pub fn new(
        got: impl Fn(String) + Send + Sync + 'static,
        err: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let scanning = RwSignal::new(false);
        Effect::new(move |_| show_camera(scanning.get()));
        // The system's back button works during a scan. Left alone, the
        // camera would stay on behind a page with no cancel button.
        on_cleanup(move || {
            if scanning.try_get_untracked() == Some(true) {
                show_camera(false);
                cancel();
            }
        });
        Self {
            scanning,
            got: Callback::new(move |(content,)| got(content)),
            err: Callback::new(move |(e,)| err(e)),
        }
    }

    pub fn start(self) {
        self.scanning.set(true);
        spawn_local(async move {
            let outcome = scan().await;
            // `Some` hands the value back: the screen is gone, and with it
            // whoever wanted to know.
            if self.scanning.try_set(false).is_some() {
                return;
            }
            match outcome {
                Ok(content) => self.got.run((content,)),
                // The user's own cancel deserves no red banner (S4). The
                // plugin rejects with exactly this, on every platform.
                Err(e) if e.contains("cancelled") => {}
                Err(e) => self.err.run((e,)),
            }
        });
    }
}

/// What is on screen during a scan. Has to sit directly in `<main>`: the
/// page's other children are hidden meanwhile.
#[component]
pub(crate) fn ScanOverlay(scanner: Scanner, hint: &'static str) -> impl IntoView {
    move || {
        scanner.scanning.get().then(|| {
            view! {
                <div class="scan-overlay">
                    <span>{hint}</span>
                    <button class="secondary" on:click=move |_| cancel()>
                        "cancel"
                    </button>
                </div>
            }
        })
    }
}

fn show_camera(on: bool) {
    if let Some(root) = document().document_element() {
        root.set_class_name(if on { "scanning" } else { "" });
    }
}

async fn scan() -> Result<String, String> {
    #[derive(Serialize)]
    struct Args {
        windowed: bool,
        formats: [&'static str; 1],
    }
    #[derive(Deserialize)]
    struct Scanned {
        content: String,
    }
    invoke::invoke::<IgnoredAny>("plugin:barcode-scanner|request_permissions", &NoArgs {}).await?;
    let args = Args {
        windowed: true,
        formats: ["QR_CODE"],
    };
    let scanned = invoke::invoke::<Scanned>("plugin:barcode-scanner|scan", &args).await?;
    Ok(scanned.content)
}

/// Rejects the pending scan, which is what ends it.
fn cancel() {
    spawn_local(async {
        let _ = invoke::invoke::<IgnoredAny>("plugin:barcode-scanner|cancel", &NoArgs {}).await;
    });
}
