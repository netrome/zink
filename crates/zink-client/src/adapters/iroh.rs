//! The production transport: iroh behind the ports (`docs/design/transport.md`
//! §5–6). Everything iroh-shaped lives here — endpoint binding, addressing,
//! stream mechanics, the router feeding `Accept`'s pull surface, and the
//! iroh-blobs push/fetch/observe machinery. The dial-spec and relay-URL
//! parsers are here too (their string formats embed iroh's id/url encodings),
//! callable from domain code as plain functions.

use std::future::Future;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;

use iroh::endpoint::{Connection, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::tls::CaTlsConfig;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
};
use iroh_blobs::BlobsProtocol;
use iroh_blobs::Hash;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesSeq, ObserveRequest, PushRequest};
use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
    RequestUpdate, ThrottleMode,
};
use iroh_blobs::store::GcConfig;
use iroh_blobs::store::ProtectOutcome;
use iroh_blobs::store::mem::MemStore;
use n0_future::StreamExt;
use zink_protocol::{BlobHash, DeviceKey, EncryptedBlob, PublicKey, RelayEntry, SYNC_ALPN};

use crate::error::Error;
use crate::ports::transport::{
    Accept, AcceptBlobs, AcceptUni, Admit, BlobEvent, Close, ConnError, Dial, DialBlobs, DialError,
    FetchBlob, Home, Inbound, InsertRelay, InvalidRelayUrl, Peer, PushBlob, RemoveRelay, Request,
    Respond,
};

/// One iroh endpoint wearing every port: dialing, blobs, inbound sync
/// requests, homing, shutdown. Cheap to clone — clones share the endpoint,
/// the router, and the inbound queue.
#[derive(Clone)]
pub struct IrohTransport {
    endpoint: Endpoint,
    /// Serves `SYNC_ALPN`, forwarding each request into `inbound`. Held for
    /// its lifetime; shut down in `close`.
    router: Arc<Router>,
    inbound: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Inbound<IrohReply>>>>,
    /// What the blob protocol reports about peers pushing to us, forwarded
    /// by the event task — `AcceptBlobs`' pull surface.
    blob_events: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<BlobEvent<IrohAdmit>>>>,
}

/// How often the inbound blob store drops what it no longer needs to hold.
/// iroh-blobs 0.103 exposes no public delete, so a pushed blob leaves memory
/// by garbage collection once nothing protects it (see `PushLedger`) — the
/// store's own timer, like the relay cache's, not a domain wait.
const INBOUND_BLOB_GC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

impl IrohTransport {
    /// The endpoint key IS the device key: mailbox auth is the connection.
    ///
    /// `home_relays` are this device's own relay-service URLs (D0b): with any
    /// set, the endpoint homes to them and stays reachable by key across NATs
    /// — iroh holepunches to a direct path when it can and falls back to
    /// relaying the (encrypted) QUIC when it can't. The relay transport is
    /// ALWAYS bound — with an empty map when no profile exists yet (De5) —
    /// so peers' relay URLs dial immediately and `insert_relay` homes the
    /// *running* endpoint.
    ///
    /// `max_inbound` caps how many bytes of one inbound request the router
    /// reads — the domain's `MAX_SYNC_REQUEST_BYTES`.
    pub(crate) async fn bind(
        device: &DeviceKey,
        home_relays: &[String],
        max_inbound: usize,
    ) -> Result<Self, Error> {
        let map: RelayMap = home_relays
            .iter()
            .map(|url| parse_relay_url(url).map(relay_config))
            .collect::<Result<_, _>>()?;
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&device.seed()))
            .relay_mode(RelayMode::Custom(map))
            // The relay serves QAD with a self-signed cert (De2) — webpki
            // roots would put a CA in the trust path, which zink relays
            // deliberately don't have. Nothing security-relevant rides on
            // this TLS: iroh connections authenticate by endpoint key, and
            // a QAD man-in-the-middle can at most misreport our observed
            // address (degraded holepunching — today's baseline anyway).
            .ca_tls_config(CaTlsConfig::insecure_skip_verify())
            .bind()
            .await
            .map_err(|e| Error::Transport(format!("bind endpoint: {e}")))?;
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let (blob_tx, blob_rx) = tokio::sync::mpsc::channel(16);
        let ledger = PushLedger::default();
        let protect = ledger.clone();
        let store = MemStore::new_with_opts(iroh_blobs::store::mem::Options {
            gc_config: Some(GcConfig {
                interval: INBOUND_BLOB_GC_INTERVAL,
                add_protected: Some(Arc::new(move |protected| {
                    let protect = protect.clone();
                    Box::pin(async move {
                        protect.protect_into(protected);
                        ProtectOutcome::Continue
                    })
                })),
            }),
        });
        let events = inbound_blob_events((*store).clone(), blob_tx, ledger);
        let router = Router::builder(endpoint.clone())
            .accept(SYNC_ALPN, ForwardHandler { tx, max_inbound })
            .accept(iroh_blobs::ALPN, BlobsProtocol::new(&store, Some(events)))
            .spawn();
        Ok(Self {
            endpoint,
            router: Arc::new(router),
            inbound: Arc::new(tokio::sync::Mutex::new(rx)),
            blob_events: Arc::new(tokio::sync::Mutex::new(blob_rx)),
        })
    }

    /// This device's peer dial string `<endpoint-id>@<ip:port>` — the format
    /// `parse_dial` reads back. Errors until the endpoint has a bound socket.
    pub(crate) fn sync_address(&self) -> Result<String, Error> {
        let addr = self.endpoint.addr();
        let sock = addr
            .ip_addrs()
            .next()
            .ok_or_else(|| Error::Transport("no bound address yet".into()))?;
        Ok(format!("{}@{}", self.endpoint.id(), sock))
    }

    /// Wait until a connection to `to` holds a holepunched direct (non-relay)
    /// path. A delivery ack alone doesn't prove one — acks ride relay-routed
    /// QUIC just as happily — so a smoke whose premise is "a direct path
    /// exists" (e.g. before killing the relays) waits for the fact itself.
    /// The learned direct address outlives this probe connection in the
    /// endpoint's remote map, which is what a later fresh dial relies on.
    #[cfg(test)]
    pub(crate) async fn await_direct_path(&self, to: &Peer, alpn: &[u8]) {
        let conn = self
            .dial(to, alpn)
            .await
            .expect("dial for the direct-path probe");
        let mut lists = std::pin::pin!(conn.connection.paths_stream());
        while let Some(list) = lists.next().await {
            if list.iter().any(|path| path.is_ip()) {
                return;
            }
        }
        panic!("connection closed before holepunching a direct path");
    }
}

impl Dial for IrohTransport {
    type Conn = IrohConn;

    fn dial(
        &self,
        to: &Peer,
        alpn: &[u8],
    ) -> impl std::future::Future<Output = Result<IrohConn, DialError>> + Send {
        let addr = endpoint_addr(to);
        async move {
            let connection = self
                .endpoint
                .connect(addr.map_err(DialError)?, alpn)
                .await
                .map_err(|e| DialError(e.to_string()))?;
            Ok(IrohConn { connection })
        }
    }
}

/// An established connection: framed round-trips plus inbound one-way
/// frames, per the one-request-per-bi-stream wire convention.
pub struct IrohConn {
    connection: Connection,
}

impl Request for IrohConn {
    async fn request(&self, frame: &[u8], max_response: usize) -> Result<Vec<u8>, ConnError> {
        let (mut send, mut recv) = self
            .connection
            .open_bi()
            .await
            .map_err(|e| ConnError(format!("open stream: {e}")))?;
        send.write_all(frame)
            .await
            .map_err(|e| ConnError(format!("send request: {e}")))?;
        send.finish()
            .map_err(|e| ConnError(format!("finish stream: {e}")))?;
        recv.read_to_end(max_response)
            .await
            .map_err(|e| ConnError(format!("read response: {e}")))
    }
}

impl AcceptUni for IrohConn {
    async fn accept_uni(&self, max: usize) -> Result<Vec<u8>, ConnError> {
        let mut recv = self
            .connection
            .accept_uni()
            .await
            .map_err(|e| ConnError(e.to_string()))?;
        recv.read_to_end(max)
            .await
            .map_err(|e| ConnError(e.to_string()))
    }
}

impl DialBlobs for IrohTransport {
    type Conn = IrohBlobConn;

    fn dial_blobs(
        &self,
        to: &Peer,
    ) -> impl std::future::Future<Output = Result<IrohBlobConn, DialError>> + Send {
        let addr = endpoint_addr(to);
        async move {
            let connection = self
                .endpoint
                .connect(addr.map_err(DialError)?, iroh_blobs::ALPN)
                .await
                .map_err(|e| DialError(e.to_string()))?;
            Ok(IrohBlobConn { connection })
        }
    }
}

/// A connection on the iroh-blobs ALPN. Push/fetch stage through a
/// throwaway in-memory store per operation — the port speaks blobs, not
/// stores.
pub struct IrohBlobConn {
    connection: Connection,
}

impl PushBlob for IrohBlobConn {
    async fn push(&self, blob: &EncryptedBlob) -> Result<(), ConnError> {
        let staging = MemStore::new();
        staging
            .add_bytes(blob.bytes.clone())
            .await
            .map_err(|e| ConnError(format!("stage blob: {e}")))?;
        let hash = Hash::from_bytes(blob.hash.0);
        let push = PushRequest::new(hash, ChunkRangesSeq::from_ranges([ChunkRanges::all()]));
        let connection = self.connection.clone();
        on_local_task(async move {
            staging
                .remote()
                .execute_push(connection.clone(), push)
                .await
                .map_err(|e| ConnError(format!("push: {e}")))?;
            await_blob_complete(&staging, &connection, hash).await
        })
        .await
    }
}

impl FetchBlob for IrohBlobConn {
    fn fetch(
        &self,
        hash: &zink_protocol::BlobHash,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ConnError>> + Send {
        let blob_hash = Hash::from_bytes(hash.0);
        let connection = self.connection.clone();
        on_local_task(async move {
            let store = MemStore::new();
            store
                .remote()
                .fetch(connection, blob_hash)
                .await
                .map_err(|e| ConnError(format!("fetch blob: {e}")))?;
            store
                .blobs()
                .get_bytes(blob_hash)
                .await
                .map(|bytes| bytes.to_vec())
                .map_err(|e| ConnError(format!("read fetched blob: {e}")))
        })
    }
}

/// Run one blob transfer on its own task and await its result. The ports
/// promise `Send` futures; on wasm32 iroh-blobs' transfer futures are not
/// (they box without the bound there), while a task's join handle is —
/// so the transfer runs where it need not be `Send` and only the handle
/// crosses the port. Natively the transfer is `Send` anyway and this is
/// one task hop. A dropped caller detaches the task; it ends with its
/// connection.
///
/// Not an `async fn` on purpose: the transfer is spawned before any future
/// is returned, so the returned one holds the handle alone.
fn on_local_task<T: Send + 'static>(
    transfer: impl Future<Output = Result<T, ConnError>> + MaybeSend + 'static,
) -> impl Future<Output = Result<T, ConnError>> + Send {
    let task = n0_future::task::spawn(transfer);
    async move {
        task.await
            .map_err(|e| ConnError(format!("blob transfer task: {e}")))?
    }
}

/// `Send` where the runtime moves tasks between threads; nothing on wasm32,
/// where there is one thread and `n0_future` spawns locally.
#[cfg(not(target_family = "wasm"))]
trait MaybeSend: Send {}
#[cfg(not(target_family = "wasm"))]
impl<T: Send> MaybeSend for T {}
#[cfg(target_family = "wasm")]
trait MaybeSend {}
#[cfg(target_family = "wasm")]
impl<T> MaybeSend for T {}

/// Push completion is not acknowledged in-band (iroh-blobs 0.103), so
/// confirm via an Observe request: wait until the relay reports the blob
/// complete. Returning right after the push would race the transfer.
///
/// The observe stream sends one initial bitfield and then *diffs*, so the
/// items must be accumulated — no single diff ever looks complete.
async fn await_blob_complete(
    store: &MemStore,
    connection: &Connection,
    hash: Hash,
) -> Result<(), ConnError> {
    let mut bitfields = std::pin::pin!(
        store
            .remote()
            .observe(connection.clone(), ObserveRequest::new(hash))
    );
    let mut current = iroh_blobs::api::proto::Bitfield::empty();
    while let Some(item) = bitfields.next().await {
        let item = item.map_err(|e| ConnError(format!("observe blob: {e}")))?;
        current.update(&item);
        if current.is_complete() {
            return Ok(());
        }
    }
    Err(ConnError(
        "relay never confirmed the blob upload".to_string(),
    ))
}

impl Accept for IrohTransport {
    type Reply = IrohReply;

    async fn accept(&self) -> Option<Inbound<IrohReply>> {
        self.inbound.lock().await.recv().await
    }
}

/// The response half of one inbound bi-stream.
pub struct IrohReply {
    send: SendStream,
}

impl Respond for IrohReply {
    async fn respond(mut self, frame: &[u8]) -> Result<(), ConnError> {
        self.send
            .write_all(frame)
            .await
            .map_err(|e| ConnError(format!("send response: {e}")))?;
        self.send
            .finish()
            .map_err(|e| ConnError(format!("finish stream: {e}")))?;
        Ok(())
    }
}

/// The router-side half of `Accept`: reads one request per bi-stream and
/// forwards `(peer, frame, reply)` into the queue the port pulls from. The
/// router runs one of these per live connection, so requests from different
/// peers interleave — the serve loop keeps that concurrency by spawning per
/// request.
#[derive(Debug, Clone)]
struct ForwardHandler {
    tx: tokio::sync::mpsc::Sender<Inbound<IrohReply>>,
    max_inbound: usize,
}

impl ProtocolHandler for ForwardHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let peer = PublicKey(*connection.remote_id().as_bytes());
        loop {
            let Ok((send, mut recv)) = connection.accept_bi().await else {
                break;
            };
            // A failed read forwards an empty frame: undecodable and
            // unreadable answer the same way (a malformed-request error).
            let frame = recv.read_to_end(self.max_inbound).await.unwrap_or_default();
            let inbound = Inbound {
                peer,
                frame,
                reply: IrohReply { send },
            };
            if self.tx.send(inbound).await.is_err() {
                break; // the client is gone; stop serving
            }
        }
        Ok(())
    }
}

impl AcceptBlobs for IrohTransport {
    type Admit = IrohAdmit;

    async fn accept_blob(&self) -> Option<BlobEvent<IrohAdmit>> {
        self.blob_events.lock().await.recv().await
    }
}

/// The admission answer for one inbound blob connection: the event task
/// relays it to the provider, which lets the connection proceed or closes
/// it with a permission code. Dropped unanswered, the connection is closed.
pub struct IrohAdmit {
    tx: tokio::sync::oneshot::Sender<bool>,
}

impl Admit for IrohAdmit {
    async fn admit(self, admitted: bool) {
        let _ = self.tx.send(admitted);
    }
}

/// What the inbound blob store must keep: the blobs of every open admitted
/// connection (a push in flight has no bytes to lose yet, but the sender
/// confirms completion with an `Observe` on the same connection, which
/// must still see the blob), plus any blob whose bytes are being read out
/// for the domain. Everything else is collectable.
#[derive(Clone, Default)]
struct PushLedger(Arc<std::sync::Mutex<PushLedgerInner>>);

#[derive(Default)]
struct PushLedgerInner {
    /// connection id → (peer, hashes pushed on it)
    open: std::collections::BTreeMap<u64, (PublicKey, std::collections::BTreeSet<Hash>)>,
    /// Hashes between "landed" and "handed to the domain".
    reading: std::collections::BTreeSet<Hash>,
}

impl PushLedger {
    fn lock(&self) -> std::sync::MutexGuard<'_, PushLedgerInner> {
        self.0.lock().expect("push ledger lock")
    }

    fn opened(&self, connection_id: u64, peer: PublicKey) {
        self.lock()
            .open
            .insert(connection_id, (peer, Default::default()));
    }

    /// Note a push on `connection_id`; the peer it came from, if the
    /// connection is one we admitted.
    fn pushing(&self, connection_id: u64, hash: Hash) -> Option<PublicKey> {
        let mut inner = self.lock();
        let (peer, hashes) = inner.open.get_mut(&connection_id)?;
        hashes.insert(hash);
        Some(*peer)
    }

    fn closed(&self, connection_id: u64) -> Option<PublicKey> {
        self.lock()
            .open
            .remove(&connection_id)
            .map(|(peer, _)| peer)
    }

    fn protect_into(&self, protected: &mut std::collections::HashSet<Hash>) {
        let inner = self.lock();
        for (_, hashes) in inner.open.values() {
            protected.extend(hashes.iter().copied());
        }
        protected.extend(inner.reading.iter().copied());
    }
}

/// The event task behind the inbound blob protocol: admission questions go
/// up as `Connected` (answered through `IrohAdmit`), completed pushes go
/// up as `Pushed` with their bytes, closes as `Closed`. A client is not a
/// blob server: `get` requests are refused outright; `observe` is served,
/// since it is how a pusher confirms its transfer landed.
///
/// iroh-blobs 0.103 dispatches *every* request kind on the mask's `get`
/// entry (upstream quirk, as the relay notes), so `get` carries the
/// intercept-and-log mode that pushes need and the handler sorts the
/// request kinds apart itself; the other entries are set to what they would
/// need once upstream dispatches on them.
fn inbound_blob_events(
    store: iroh_blobs::api::Store,
    up: tokio::sync::mpsc::Sender<BlobEvent<IrohAdmit>>,
    ledger: PushLedger,
) -> EventSender {
    let mask = EventMask {
        connected: ConnectMode::Intercept,
        get: RequestMode::InterceptLog,
        get_many: RequestMode::InterceptLog,
        push: RequestMode::InterceptLog,
        observe: ObserveMode::Intercept,
        throttle: ThrottleMode::None,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    n0_future::task::spawn(async move {
        while let Some(message) = rx.recv().await {
            match message {
                ProviderMessage::ClientConnected(msg) => {
                    let connection_id = msg.inner.connection_id;
                    let Some(id) = msg.inner.endpoint_id else {
                        msg.tx.send(Err(AbortReason::Permission)).await.ok();
                        continue;
                    };
                    let peer = PublicKey(*id.as_bytes());
                    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
                    ledger.opened(connection_id, peer);
                    if up
                        .send(BlobEvent::Connected {
                            peer,
                            admit: IrohAdmit { tx: answer_tx },
                        })
                        .await
                        .is_err()
                    {
                        break; // the client is gone; stop serving
                    }
                    // Answered on its own task so one slow decision never
                    // blocks another connection's events. A declined
                    // connection gets no close event from the provider, so
                    // its ledger entry goes here.
                    let ledger = ledger.clone();
                    n0_future::task::spawn(async move {
                        let admitted = answer_rx.await.unwrap_or(false);
                        if !admitted {
                            ledger.closed(connection_id);
                        }
                        msg.tx
                            .send(if admitted {
                                Ok(())
                            } else {
                                Err(AbortReason::Permission)
                            })
                            .await
                            .ok();
                    });
                }
                ProviderMessage::ConnectionClosed(msg) => {
                    if let Some(peer) = ledger.closed(msg.inner.connection_id)
                        && up.send(BlobEvent::Closed { peer }).await.is_err()
                    {
                        break;
                    }
                }
                ProviderMessage::PushRequestReceived(msg) => {
                    let hash = msg.inner.request.hash;
                    let Some(peer) = ledger.pushing(msg.inner.connection_id, hash) else {
                        msg.tx.send(Err(AbortReason::Permission)).await.ok();
                        continue;
                    };
                    msg.tx.send(Ok(())).await.ok();
                    // Completion is the transfer's own report: the store
                    // verified every chunk against `hash` on the way in.
                    let (store, up, ledger, mut updates) =
                        (store.clone(), up.clone(), ledger.clone(), msg.rx);
                    n0_future::task::spawn(async move {
                        while let Ok(Some(update)) = updates.recv().await {
                            if !matches!(update, RequestUpdate::Completed(_)) {
                                continue;
                            }
                            ledger.lock().reading.insert(hash);
                            match store.get_bytes(hash).await {
                                Ok(bytes) => {
                                    let blob = EncryptedBlob {
                                        hash: BlobHash(*hash.as_bytes()),
                                        bytes: bytes.to_vec(),
                                    };
                                    let _ = up.send(BlobEvent::Pushed { peer, blob }).await;
                                }
                                Err(error) => {
                                    tracing::warn!(%hash, %error, "pushed blob not readable")
                                }
                            }
                            ledger.lock().reading.remove(&hash);
                        }
                    });
                }
                ProviderMessage::ObserveRequestReceived(msg) => {
                    msg.tx.send(Ok(())).await.ok();
                }
                ProviderMessage::GetRequestReceived(msg) => {
                    msg.tx.send(Err(AbortReason::Permission)).await.ok();
                }
                ProviderMessage::GetManyRequestReceived(msg) => {
                    msg.tx.send(Err(AbortReason::Permission)).await.ok();
                }
                ProviderMessage::Throttle(msg) => {
                    msg.tx.send(Ok(())).await.ok();
                }
                _ => {}
            }
        }
    });
    EventSender::new(tx, mask)
}

impl Home for IrohTransport {
    fn online(&self) -> impl std::future::Future<Output = ()> + Send {
        self.endpoint.online()
    }
}

impl InsertRelay for IrohTransport {
    async fn insert_relay(&self, url: &str) -> Result<(), InvalidRelayUrl> {
        let url = RelayUrl::from_str(url)
            .map_err(|e| InvalidRelayUrl(format!("relay url {url}: {e}")))?;
        self.endpoint
            .insert_relay(url.clone(), Arc::new(relay_config(url)))
            .await;
        Ok(())
    }
}

impl RemoveRelay for IrohTransport {
    async fn remove_relay(&self, url: &str) {
        // A URL that never parsed was never inserted — nothing to remove.
        if let Ok(url) = RelayUrl::from_str(url) {
            self.endpoint.remove_relay(&url).await;
        }
    }
}

impl Close for IrohTransport {
    async fn close(&self) {
        let _ = self.router.shutdown().await;
        self.endpoint.close().await;
    }
}

/// One home relay's client-side config. Same-port convention (De2): the
/// relay serves QUIC address discovery on UDP at the relay URL's own port
/// number (TCP for HTTP relaying and UDP for QAD coexist at one number, and
/// distinct URLs get distinct QAD ports — multi-relay on one host stays
/// collision-free). A URL with no explicit port keeps iroh's default QAD
/// port (7842), which is exactly the convention standard iroh relays use.
fn relay_config(url: RelayUrl) -> RelayConfig {
    let port = url.port();
    let mut config = RelayConfig::from(url);
    if let (Some(port), Some(quic)) = (port, config.quic.as_mut()) {
        quic.port = port;
    }
    config
}

/// Parse an iroh relay URL from a `RelayEntry.relay_url` value — validation
/// for values that later reach `Home::insert_relay` or a `Peer`'s hints.
pub(crate) fn parse_relay_url(url: &str) -> Result<RelayUrl, Error> {
    RelayUrl::from_str(url).map_err(|e| Error::InvalidInput(format!("relay url {url}: {e}")))
}

/// A dialable `Peer` from a key + its relay URLs (from its ContactRecord),
/// both validated here — the same early rejection the pre-port code did at
/// address-build time, so an undialable record is an input error, not a
/// spent dial.
pub(crate) fn validated_peer(key: PublicKey, relay_urls: Vec<String>) -> Result<Peer, Error> {
    EndpointId::from_bytes(&key.0)
        .map_err(|e| Error::InvalidInput(format!("peer endpoint id: {e}")))?;
    for url in &relay_urls {
        parse_relay_url(url)?;
    }
    Ok(Peer {
        key,
        relays: relay_urls,
        sockets: Vec::new(),
    })
}

/// `<endpoint-id>@<ip:port>`, as printed by `zink-relay` and `sync_address`.
/// Tolerates the full relay spec `<endpoint-id>@<ip:port>#<relay-url>` —
/// dialing only needs the part before the `#`.
pub(crate) fn parse_dial(spec: &str) -> Result<Peer, Error> {
    let spec = spec.split_once('#').map_or(spec, |(dial, _)| dial);
    let (id, sock) = spec
        .split_once('@')
        .ok_or_else(|| Error::InvalidInput("relay must be <endpoint-id>@<ip:port>".into()))?;
    let id = EndpointId::from_str(id)
        .map_err(|e| Error::InvalidInput(format!("relay endpoint id: {e}")))?;
    let sock = SocketAddr::from_str(sock)
        .map_err(|e| Error::InvalidInput(format!("relay socket addr: {e}")))?;
    Ok(Peer {
        key: PublicKey(*id.as_bytes()),
        relays: Vec::new(),
        sockets: vec![sock],
    })
}

/// A relay's mailbox endpoint as a dialable `Peer`: the socket from its dial
/// string plus the same service's relay URL, when the entry carries one. The
/// relay homes its mailbox endpoint on its own relay server, so the URL
/// reaches it by key — the only route for a client with no UDP (a browser),
/// a second route for any other.
///
/// The URL is a hint beside a socket that may work alone, so one that does
/// not parse is left out rather than failing the dial.
pub(crate) fn mailbox_peer(relay: &RelayEntry) -> Result<Peer, Error> {
    let mut peer = parse_dial(&relay.mailbox)?;
    if let Some(url) = &relay.relay_url
        && parse_relay_url(url).is_ok()
    {
        peer.relays.push(url.clone());
    }
    Ok(peer)
}

/// A `Peer`'s iroh addressing: the key as the endpoint id, every relay URL
/// and socket as hints. iroh routes initial signaling via the relay, then
/// holepunches to a direct path or falls back to relaying.
fn endpoint_addr(to: &Peer) -> Result<EndpointAddr, String> {
    let id = EndpointId::from_bytes(&to.key.0).map_err(|e| format!("peer endpoint id: {e}"))?;
    let mut addr = EndpointAddr::new(id);
    for url in &to.relays {
        let url = RelayUrl::from_str(url).map_err(|e| format!("relay url {url}: {e}"))?;
        addr = addr.with_relay_url(url);
    }
    for sock in &to.sockets {
        addr = addr.with_ip_addr(*sock);
    }
    Ok(addr)
}
