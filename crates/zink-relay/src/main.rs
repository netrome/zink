//! Relay binary: iroh endpoint + mailbox ALPN + blob cache, persisted on
//! disk (slice B5) — plus, since D0b, the embedded **iroh relay server**
//! (plain HTTP, no TLS/domain for native clients): one service = iroh
//! relaying (peer rendezvous + holepunch coordination) + mailbox/blobs.
//! Since De2 the relay server also answers **QUIC address discovery** (QAD,
//! the STUN replacement) on UDP at the same port number as the HTTP relay —
//! the *same-port convention* clients use to derive the QAD port from the
//! relay URL. Without it a homing client's first net-report waits out the
//! full probe timeout (~3 s) before the endpoint reports online, and
//! address discovery for holepunching is disco-only.
//!
//! Runs self-sufficient: no external iroh relays or discovery services. A
//! zink relay sits on a publicly reachable address and clients dial it by
//! its full `EndpointAddr` (id + socket addrs), which the ContactRecord's
//! `relays` field carries (SPEC §3.6). Clients *home* to the iroh relay
//! URL (`RelayMode::Custom`) to stay reachable by key across NATs — and so
//! does the mailbox endpoint itself, on its own relay server, which lets a
//! client with no UDP (a browser) reach the mailbox by key through that URL.
//!
//! ```text
//! zink-relay [data-dir] [--port <udp-port>] [--relay-port <tcp-port>]
//!            [--public-url <url>] [--allow-list <file>]
//!            [--max-mailboxes <n>] [--blob-budget <MiB>]
//!            [--wake <public|off|dev>] [--wake-hosts <host,host,...>]
//!            # defaults: ./zink-relay-data, ephemeral, ephemeral,
//!            #           http://<ip>:<relay-port>, open, 128, 2048, public
//! ```
//!
//! A deployed relay wants a fixed `--port` and `--relay-port` so its
//! printed spec survives restarts (the endpoint key already does, via
//! `relay.key`). One that browsers should reach also wants `--public-url`:
//! the `https://` address a reverse proxy gives its relay server, which
//! the printed spec then names (project 11).
//!
//! **Bounded on purpose (R1/R2).** Both stores have a ceiling and the binary
//! prints their sum on every start: mailboxes by admission policy + a
//! per-mailbox byte cap, blobs by a total budget the sweep evicts down to.
//! Blob pushes stay *ungated* — a sender pushing for one of our recipients is
//! legitimate and will not be on any allow-list — so bytes, not identity, are
//! what bounds them.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointId, RelayUrl, SecretKey};
use iroh_relay::defaults::DEFAULT_RELAY_QUIC_PORT;
use iroh_relay::server::{QuicConfig, RelayConfig, Server, ServerConfig};
use zink_relay::admission::{AllowListFile, OpenToAll};
use zink_relay::blobs::{BlobCacheConfig, DEFAULT_BLOB_BUDGET_BYTES, fs_blob_cache};
use zink_relay::clock::SystemClock;
use zink_relay::fs::FsMailboxStore;
use zink_relay::http_wake::HttpWake;
use zink_relay::mailbox::MailboxService;
use zink_relay::net::{home_on_embedded_relay, spawn_relay_router};
use zink_relay::store::{DEFAULT_MAILBOX_MAX_BYTES, DEFAULT_MAX_MAILBOXES};
use zink_relay::wake::{DEFAULT_WAKE_GRACE, WakePolicy};

const USAGE: &str = "usage: zink-relay [data-dir] [--port <udp-port>] [--relay-port <tcp-port>]
                   [--public-url <url>] [--allow-list <file>]
                   [--max-mailboxes <n>] [--blob-budget <MiB>]
                   [--wake <public|off|dev>] [--wake-hosts <host,host,...>]

  data-dir          where mailboxes, the blob cache, and the relay's identity
                    key live (default: ./zink-relay-data)
  --port <udp-port> fixed UDP port, so the dial string survives restarts
                    (default: ephemeral)
  --relay-port <tcp-port>
                    fixed HTTP port for the embedded iroh relay server —
                    peer rendezvous/holepunch coordination; clients home to
                    it. QUIC address discovery is served on the same port
                    number over UDP — open both (default: ephemeral)
  --public-url <url>
                    the address clients reach the relay server at, when it is
                    not http://<ip>:<relay-port>: the https:// one a reverse
                    proxy gives it, which a browser client needs. Printed in
                    the relay spec and its QR. Clients look for QUIC address
                    discovery on UDP at this URL's port, or 7842 if it names
                    none — so run with --relay-port 7842, or forward that
                    UDP port to --relay-port
  --allow-list <file>
                    only these keys may register a mailbox — one hex key per
                    line, '#' comments; re-read per registration, so adding a
                    friend needs no restart. A missing file permits NOBODY
                    (fails closed). Default: open to any key
  --max-mailboxes <n>
                    hard ceiling on hosted mailboxes (default: 128). With
                    --allow-list this is belt-and-braces; without it, it is
                    the only thing bounding the mailbox count
  --blob-budget <MiB>
                    total size of the encrypted blob cache (default: 2048).
                    Blob pushes are deliberately UNGATED — a sender pushing
                    for your friend is legitimate and won't be on any list —
                    so a size budget, not an allow-list, is what bounds them.
                    Over budget, the sweep evicts oldest-pushed first
  --wake <public|off|dev>
                    which wake URLs to honour. A device may register a URL
                    for the relay to POST (empty body) when its mail sits
                    undrained; that URL is client-supplied, so this is the
                    relay making requests to addresses strangers chose.
                    public: https only, public addresses only, no redirects
                    (default). off: never. dev: also http and private
                    addresses, for local testing only
  --wake-hosts <host,host,...>
                    as `--wake public`, restricted to these hosts (the push
                    gateways you are willing to contact)
  -h, --help        this text
  -V, --version     version + build info";

/// Package version + `git describe` (commit, nearest tag, dirty marker),
/// embedded by build.rs.
fn version() -> String {
    format!(
        "zink-relay {} ({})",
        env!("CARGO_PKG_VERSION"),
        env!("ZINK_BUILD_INFO")
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    init_tracing();
    let Args {
        data_dir,
        port,
        relay_port,
        public_url,
        allow_list,
        max_mailboxes,
        blob_budget,
        wake_policy,
    } = parse_args();
    std::fs::create_dir_all(&data_dir)?;

    // The embedded iroh relay server (D0b): plain HTTP — `RelayConfig::new`
    // is `tls: None`, so no domain/cert in the binary; a browser client
    // needs the operator's reverse proxy to put HTTPS in front of it.
    // Untrusted like the mailbox: it coordinates holepunching and forwards
    // *encrypted* QUIC. QAD rides on UDP at the same port number (De2,
    // same-port convention).
    let (relay_server, relay_http_port) = spawn_relay_server(relay_port).await?;

    // The endpoint key must survive restarts: it IS the relay's identity —
    // the dial strings in every ContactRecord point at it. Homed on the
    // relay server above, so the mailbox answers by key through the relay
    // URL too, not only at its socket address.
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(load_or_create_key(&data_dir.join("relay.key"))?)
        .relay_mode(home_on_embedded_relay(relay_http_port));
    if let Some(port) = port {
        builder = builder.bind_addr((Ipv4Addr::UNSPECIFIED, port))?;
    }
    let endpoint = builder.bind().await?;
    // First log line = what's running — `journalctl -u zink-relay` answers
    // "which build is deployed?" without touching the binary.
    println!("{} listening (data: {})", version(), data_dir.display());
    println!("  endpoint id: {}", endpoint.id());
    // The full relay spec `<id>@<ip:port>#<relay-url>` — what users paste
    // into a profile: mailbox dial string + the same host's iroh relay URL.
    // Each spec also prints as a scannable `ZINK-RELAY:` QR (R4,
    // relay-lifecycle): phones add this relay by camera, and the block
    // lands in journalctl, so a deployed service shows it once per boot.
    for sock in endpoint.addr().ip_addrs() {
        let spec = relay_spec(endpoint.id(), *sock, relay_http_port, public_url.as_ref());
        println!("  relay spec: {spec}");
        let payload = format!("{}{spec}", zink_protocol::RelayEntry::QR_PREFIX);
        match qrcode::QrCode::new(payload.as_bytes()) {
            Ok(code) => println!(
                "{}",
                code.render::<qrcode::render::unicode::Dense1x2>().build()
            ),
            Err(error) => eprintln!("  (no QR for this spec: {error})"),
        }
    }
    println!("  QAD: udp/{relay_http_port} (self-signed TLS)");
    // Clients derive the QAD port from the relay URL, so a public URL can
    // point them at a port this relay is not answering on.
    if let Some(expected) = public_url.as_ref().map(qad_port_clients_expect)
        && expected != relay_http_port
    {
        println!(
            "  ⚠ clients given the public URL look for QAD on udp/{expected}: \
             forward it to udp/{relay_http_port}, or run with --relay-port {expected}"
        );
    }

    let mailboxes = FsMailboxStore::new(data_dir.join("mailboxes"));
    let blob_config = BlobCacheConfig {
        max_total_bytes: blob_budget,
        ..BlobCacheConfig::default()
    };
    let blob_store = fs_blob_cache(
        &data_dir.join("blobs"),
        blob_config,
        SystemClock,
        SystemClock,
    )
    .await?;
    // Both ceilings, stated up front: an operator running this beside other
    // services should not have to read the source to know the worst case.
    let who = match &allow_list {
        Some(list) => format!("allow-list {}", list.path().display()),
        None => "OPEN to any key".to_string(),
    };
    println!(
        "  mailboxes: {who} · max {max_mailboxes} · ≤ {} MiB each → ≤ {} MiB total",
        DEFAULT_MAILBOX_MAX_BYTES / (1 << 20),
        max_mailboxes as u64 * DEFAULT_MAILBOX_MAX_BYTES / (1 << 20),
    );
    println!(
        "  blobs: ungated pushes, ≤ {} MiB each · budget {} MiB (oldest evicted first)",
        blob_config.max_blob_bytes / (1 << 20),
        blob_budget / (1 << 20),
    );
    // The one number an operator actually needs: what this data dir can grow
    // to. Stating it beats making them add up three caps from the source.
    println!(
        "  → data dir bounded at ≈ {} MiB total",
        (max_mailboxes as u64 * DEFAULT_MAILBOX_MAX_BYTES + blob_budget) / (1 << 20),
    );
    println!(
        "  wakes: {}",
        match &wake_policy {
            WakePolicy::Off => "off".to_string(),
            WakePolicy::Public => "any public https URL a device registers".to_string(),
            WakePolicy::Hosts(hosts) => format!(
                "https, only to {}",
                hosts.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
            WakePolicy::Dev => "DEV: http and private addresses allowed".to_string(),
        }
    );
    let wake = HttpWake::new(&wake_policy)?;
    // Two admission types monomorphize to two service types; the router is
    // concrete, so each arm builds and spawns its own.
    let router = match allow_list {
        // Turbofish: `MailboxService`'s admission parameter defaults to
        // `OpenToAll` (so `new` stays a one-liner), and a default is used
        // rather than inferred.
        Some(list) => spawn_relay_router(
            endpoint,
            MailboxService::<_, AllowListFile>::with_admission(mailboxes, list, max_mailboxes)
                .with_wake_policy(wake_policy),
            &blob_store,
            wake,
            DEFAULT_WAKE_GRACE,
            SystemClock,
            SystemClock,
        ),
        None => spawn_relay_router(
            endpoint,
            MailboxService::with_admission(mailboxes, OpenToAll, max_mailboxes)
                .with_wake_policy(wake_policy),
            &blob_store,
            wake,
            DEFAULT_WAKE_GRACE,
            SystemClock,
            SystemClock,
        ),
    };

    tokio::signal::ctrl_c().await?;
    router.shutdown().await?;
    relay_server.shutdown().await?;
    Ok(())
}

/// What users paste or scan to use this relay: the mailbox's dial string
/// and the URL of the relay server beside it. That URL is the operator's
/// `public_url` when they gave one, else plain HTTP at this address.
fn relay_spec(
    id: EndpointId,
    mailbox: std::net::SocketAddr,
    relay_http_port: u16,
    public_url: Option<&RelayUrl>,
) -> String {
    match public_url {
        // Bare, as the operator would write it: the URL prints its root
        // path, and a spec is read and typed by people.
        Some(url) => format!("{id}@{mailbox}#{}", url.as_str().trim_end_matches('/')),
        // A URL host must bracket IPv6 literals ([::1]:4456, not ::1:4456).
        None => format!(
            "{id}@{mailbox}#http://{}",
            std::net::SocketAddr::new(mailbox.ip(), relay_http_port)
        ),
    }
}

/// The UDP port a client homed on `url` looks for QAD at: the URL's own
/// port, or iroh's default when it names none (the same-port convention,
/// zink-client's `relay_config`).
fn qad_port_clients_expect(url: &RelayUrl) -> u16 {
    url.port().unwrap_or(DEFAULT_RELAY_QUIC_PORT)
}

/// Spawn the embedded iroh relay server: HTTP relaying on TCP + QAD on UDP,
/// both at the same port number (clients derive the QAD port from the relay
/// URL, so the two must agree). An ephemeral port is picked here rather than
/// left to the OS — two `:0` binds would land on different numbers; retried
/// in case the picked pair races another process.
async fn spawn_relay_server(
    relay_port: Option<u16>,
) -> Result<(Server, u16), Box<dyn std::error::Error + Send + Sync>> {
    let attempts = if relay_port.is_some() { 1 } else { 3 };
    let mut last_error: Box<dyn std::error::Error + Send + Sync> = "no port attempted".into();
    for _ in 0..attempts {
        let port = match relay_port {
            Some(port) => port,
            None => std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
                .local_addr()?
                .port(),
        };
        let mut config = ServerConfig::default();
        config.relay = Some(RelayConfig::new((Ipv4Addr::UNSPECIFIED, port)));
        let mut quic = QuicConfig::new((Ipv4Addr::UNSPECIFIED, port));
        quic.server_config = Some(qad_tls_config()?);
        config.quic = Some(quic);
        match Server::spawn(config).await {
            Ok(server) => {
                let http_port = server
                    .http_addr()
                    .ok_or("iroh relay server has no http addr")?
                    .port();
                return Ok((server, http_port));
            }
            Err(e) => last_error = e.into(),
        }
    }
    Err(last_error)
}

/// The QAD endpoint's TLS 1.3 config (QUIC requires TLS; iroh rejects
/// anything below 1.3). The cert is self-signed and regenerated every start:
/// no domain, no CA, nothing pins it — clients deliberately don't verify it
/// (iroh connections authenticate by endpoint key; a QAD man-in-the-middle
/// can at most misreport a client's observed address, degrading holepunching
/// to the relayed path — see zink-client's `net.rs`).
fn qad_tls_config() -> Result<rustls::ServerConfig, Box<dyn std::error::Error + Send + Sync>> {
    let cert = rcgen::generate_simple_self_signed(vec!["zink-relay".to_string()])?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![cert.cert.der().clone()], key.into())?;
    Ok(config)
}

struct Args {
    data_dir: PathBuf,
    port: Option<u16>,
    relay_port: Option<u16>,
    /// `None` = the relay server is reached at `http://<ip>:<relay-port>`.
    public_url: Option<RelayUrl>,
    /// `None` = open to any key (still capped by `max_mailboxes`).
    allow_list: Option<AllowListFile>,
    max_mailboxes: usize,
    blob_budget: u64,
    wake_policy: WakePolicy,
}

/// The flags in [`USAGE`], in any order. `-h`/`-V` print and exit; argument
/// mistakes print usage and exit(2) — never a Debug-dumped error, and never
/// silently taken as the data dir.
fn parse_args() -> Args {
    let bad = |message: &str| -> ! {
        eprintln!("{message}\n{USAGE}");
        std::process::exit(2);
    };
    let mut data_dir = None;
    let mut port = None;
    let mut relay_port = None;
    let mut public_url = None;
    let mut allow_list = None;
    let mut max_mailboxes = DEFAULT_MAX_MAILBOXES;
    let mut blob_budget = DEFAULT_BLOB_BUDGET_BYTES;
    let mut wake_policy = None;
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
            "--port" => {
                let Some(value) = args.next() else {
                    bad("missing value for --port");
                };
                match value.parse() {
                    Ok(value) => port = Some(value),
                    Err(e) => bad(&format!("--port: {e}")),
                }
            }
            "--relay-port" => {
                let Some(value) = args.next() else {
                    bad("missing value for --relay-port");
                };
                match value.parse() {
                    Ok(value) => relay_port = Some(value),
                    Err(e) => bad(&format!("--relay-port: {e}")),
                }
            }
            "--public-url" => {
                let Some(value) = args.next() else {
                    bad("missing value for --public-url");
                };
                match parse_public_url(&value) {
                    Ok(url) => public_url = Some(url),
                    Err(e) => bad(&format!("--public-url: {e}")),
                }
            }
            "--allow-list" => {
                let Some(value) = args.next() else {
                    bad("missing value for --allow-list");
                };
                allow_list = Some(AllowListFile::new(value));
            }
            "--max-mailboxes" => {
                let Some(value) = args.next() else {
                    bad("missing value for --max-mailboxes");
                };
                match value.parse::<usize>() {
                    Ok(0) => bad("--max-mailboxes must be at least 1"),
                    Ok(value) => max_mailboxes = value,
                    Err(e) => bad(&format!("--max-mailboxes: {e}")),
                }
            }
            "--blob-budget" => {
                let Some(value) = args.next() else {
                    bad("missing value for --blob-budget");
                };
                match value.parse::<u64>() {
                    Ok(0) => bad("--blob-budget must be at least 1 MiB"),
                    Ok(mib) => blob_budget = mib * (1 << 20),
                    Err(e) => bad(&format!("--blob-budget: {e}")),
                }
            }
            "--wake" | "--wake-hosts" if wake_policy.is_some() => {
                bad("give one of --wake and --wake-hosts, once");
            }
            "--wake" => {
                wake_policy = Some(match args.next().as_deref() {
                    Some("public") => WakePolicy::Public,
                    Some("off") => WakePolicy::Off,
                    Some("dev") => WakePolicy::Dev,
                    Some(other) => bad(&format!("--wake: unknown policy {other}")),
                    None => bad("missing value for --wake"),
                });
            }
            "--wake-hosts" => {
                let Some(value) = args.next() else {
                    bad("missing value for --wake-hosts");
                };
                let hosts: std::collections::BTreeSet<String> = value
                    .split(',')
                    .map(|host| host.trim().to_ascii_lowercase())
                    .filter(|host| !host.is_empty())
                    .collect();
                if hosts.is_empty() {
                    bad("--wake-hosts needs at least one host");
                }
                wake_policy = Some(WakePolicy::Hosts(hosts));
            }
            flag if flag.starts_with('-') => bad(&format!("unknown flag {flag}")),
            _ if data_dir.is_some() => bad("more than one data-dir given"),
            _ => data_dir = Some(PathBuf::from(arg)),
        }
    }
    Args {
        data_dir: data_dir.unwrap_or_else(|| PathBuf::from("./zink-relay-data")),
        port,
        relay_port,
        public_url,
        allow_list,
        max_mailboxes,
        blob_budget,
        wake_policy: wake_policy.unwrap_or(WakePolicy::Public),
    }
}

/// An `http(s)://` URL with nothing after the host: clients join the relay
/// server's paths onto it, and a fragment would end the spec early.
fn parse_public_url(value: &str) -> Result<RelayUrl, String> {
    let url: RelayUrl = value.parse().map_err(|e| format!("{value}: {e}"))?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err(format!("{value}: must start with https:// or http://"));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(format!(
            "{value}: must be a bare address, like https://relay.example"
        ));
    }
    Ok(url)
}

/// Logs to stderr, off unless `RUST_LOG` is set (default `warn` so real
/// warnings still surface). `RUST_LOG=zink_relay=debug,iroh=info` for the
/// live-delivery detail.
fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init()
        .ok();
}

fn load_or_create_key(path: &Path) -> Result<SecretKey, Box<dyn std::error::Error + Send + Sync>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            Ok(SecretKey::from_bytes(bytes.as_slice().try_into().map_err(
                |_| format!("{} is not a 32-byte key", path.display()),
            )?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            write_private(path, &key.to_bytes())?;
            Ok(key)
        }
        Err(e) => Err(format!("read {}: {e}", path.display()).into()),
    }
}

/// Write the relay's identity key owner-only (0600 on Unix) — it must not be
/// world-readable. Small enough to keep here rather than take a dependency
/// on the client crate just for a file-permission helper.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    fn id() -> EndpointId {
        SecretKey::from_bytes(&[7; 32]).public()
    }

    #[test]
    fn relay_spec__should_name_plain_http_at_the_mailbox_address_by_default() {
        // Given
        let mailbox = "203.0.113.9:4400".parse().unwrap();

        // When
        let spec = relay_spec(id(), mailbox, 4401, None);

        // Then
        assert_eq!(
            spec,
            format!("{}@203.0.113.9:4400#http://203.0.113.9:4401", id())
        );
    }

    #[test]
    fn relay_spec__should_name_the_public_url_when_given_one() {
        // Given
        let mailbox = "203.0.113.9:4400".parse().unwrap();
        let public_url = parse_public_url("https://relay.example").unwrap();

        // When
        let spec = relay_spec(id(), mailbox, 4401, Some(&public_url));

        // Then: a spec clients parse back to the same two parts
        assert_eq!(
            spec,
            format!("{}@203.0.113.9:4400#https://relay.example", id())
        );
        let entry = zink_protocol::RelayEntry::from_spec(&spec);
        assert_eq!(entry.relay_url.as_deref(), Some("https://relay.example"));
    }

    #[test]
    fn parse_public_url__should_refuse_what_clients_could_not_home_on() {
        // Given
        let urls = [
            "relay.example",
            "ftp://relay.example",
            "https://relay.example/zink",
            "https://relay.example/?a=b",
            "https://relay.example/#x",
        ];

        // When
        let parsed = urls.map(|url| parse_public_url(url).is_ok());

        // Then
        assert_eq!(parsed, [false; 5]);
    }

    #[test]
    fn qad_port_clients_expect__should_follow_the_url_then_irohs_default() {
        // Given
        let bare = parse_public_url("https://relay.example").unwrap();
        let ported = parse_public_url("http://203.0.113.9:4401").unwrap();

        // When
        let ports = [&bare, &ported].map(qad_port_clients_expect);

        // Then
        assert_eq!(ports, [7842, 4401]);
    }
}
