//! Push gateway binary: listens for wake POSTs and forwards them to FCM.
//!
//! ```text
//! zink-push --service-account <file> [--listen <addr:port>]
//!           # default listen: 127.0.0.1:4410
//! ```
//!
//! Plain HTTP on purpose: run it behind the reverse proxy that already
//! terminates TLS for the host, and publish `https://<host>/fcm/<token>`
//! as the wake URL shape for the app build this gateway serves.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use zink_push::clock::SystemClock;
use zink_push::fcm::{FcmPush, ServiceAccount};
use zink_push::gateway::{Gateway, RateLimit};
use zink_push::http::serve;

const USAGE: &str = "usage: zink-push --service-account <file> [--listen <addr:port>]

  --service-account <file>
                    the Firebase service-account key (JSON) for the project
                    the app was built against. The one secret here: keep it
                    owner-readable only, and off any build machine
  --listen <addr:port>
                    where to serve plain HTTP (default: 127.0.0.1:4410).
                    Put a TLS-terminating reverse proxy in front; relays
                    only POST to https URLs
  -h, --help        this text
  -V, --version     version + build info

Serves POST /fcm/<token> with no body: 204 sent, 410 token dead, 429 rate
limited, 502 FCM refused this gateway, 503 FCM unavailable.";

/// Package version + `git describe`, embedded by build.rs.
fn version() -> String {
    format!(
        "zink-push {} ({})",
        env!("CARGO_PKG_VERSION"),
        env!("ZINK_BUILD_INFO")
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    init_tracing();
    let Args {
        service_account,
        listen,
    } = parse_args();

    let bytes = std::fs::read(&service_account)
        .map_err(|e| format!("read {}: {e}", service_account.display()))?;
    let account = ServiceAccount::from_json(&bytes)
        .map_err(|e| format!("{}: {e}", service_account.display()))?;
    let project = account.project_id().to_string();
    let limit = RateLimit::default();
    let gateway = Arc::new(Gateway::new(
        FcmPush::new(account, SystemClock, SystemClock)?,
        SystemClock,
        limit,
    ));

    let listener = tokio::net::TcpListener::bind(listen).await?;
    // First log line = what's running, as on the relay.
    println!(
        "{} listening on http://{}",
        version(),
        listener.local_addr()?
    );
    println!("  firebase project: {project}");
    println!(
        "  wake URL shape: https://<this host>/fcm/<token> · ≤ {} wakes per token per {} s",
        limit.max,
        limit.per.as_secs()
    );

    tokio::select! {
        served = serve(listener, gateway) => served?,
        signal = tokio::signal::ctrl_c() => signal?,
    }
    Ok(())
}

struct Args {
    service_account: PathBuf,
    listen: SocketAddr,
}

/// `-h`/`-V` print and exit; argument mistakes print usage and exit(2).
fn parse_args() -> Args {
    let bad = |message: &str| -> ! {
        eprintln!("{message}\n{USAGE}");
        std::process::exit(2);
    };
    let mut service_account = None;
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 4410));
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("{}", version());
                std::process::exit(0);
            }
            "--service-account" => {
                let Some(value) = args.next() else {
                    bad("missing value for --service-account");
                };
                service_account = Some(PathBuf::from(value));
            }
            "--listen" => {
                let Some(value) = args.next() else {
                    bad("missing value for --listen");
                };
                match value.parse() {
                    Ok(value) => listen = value,
                    Err(e) => bad(&format!("--listen: {e}")),
                }
            }
            other => bad(&format!("unknown argument {other}")),
        }
    }
    let Some(service_account) = service_account else {
        bad("--service-account is required");
    };
    Args {
        service_account,
        listen,
    }
}

/// Logs to stderr, `warn` unless `RUST_LOG` says otherwise.
fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init()
        .ok();
}
