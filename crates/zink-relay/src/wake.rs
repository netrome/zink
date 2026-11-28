//! Waking a device whose deposits sit undrained
//! (`docs/design/mailbox-wire-protocol.md`, "The wake").
//!
//! A device may register a wake URL with its mailbox. When a deposit lands
//! and is not drained, the relay sends that URL one empty POST. Three parts
//! live here: the operator's **policy** (which URLs this relay will contact
//! at all), the **port** that sends a wake, and the **scheduler** that
//! decides when one is due.
//!
//! The wake carries nothing: no body, no sender, no count. What is behind
//! the URL (a push gateway, usually) is not this relay's business.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use url::{Host, Url};
use zink_protocol::{PublicKey, WakeUrl};

use crate::admission::Admission;
use crate::clock::Clock;
use crate::mailbox::MailboxService;
use crate::store::MailboxStore;

/// How long a deposit may sit beside a live connection before the relay
/// stops trusting that connection and wakes the device. A healthy client
/// drains within a round-trip of its nudge; a socket frozen by a sleeping
/// phone looks just as alive and never does.
pub const DEFAULT_WAKE_GRACE: Duration = Duration::from_secs(5);

/// Bound on one wake request. Best-effort: a wake that cannot be sent in
/// this long is dropped, not queued.
const WAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Which wake URLs this relay will contact. Operator policy: a wake URL is
/// supplied by the client, so honouring one means making an outbound
/// request to an address a stranger chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakePolicy {
    /// Never wake anyone.
    Off,
    /// Any `https` URL on a public address.
    Public,
    /// As `Public`, and only these hosts.
    Hosts(BTreeSet<String>),
    /// Development only: `http` too, and loopback or private addresses.
    Dev,
}

impl WakePolicy {
    /// The URL as something this relay will POST to, or `None` if policy
    /// refuses it. Checks what the string alone can show; a host *name*
    /// that resolves to a private address is refused later, by the adapter
    /// that does the resolving ([`is_public`]).
    pub fn target(&self, wake: &WakeUrl) -> Option<WakeTarget> {
        let url = Url::parse(wake.as_str()).ok()?;
        let host = url.host()?;
        let permitted = match self {
            Self::Off => false,
            Self::Dev => matches!(url.scheme(), "http" | "https"),
            Self::Public => url.scheme() == "https" && literal_is_public(&host),
            Self::Hosts(hosts) => {
                url.scheme() == "https"
                    && literal_is_public(&host)
                    && hosts.contains(&host.to_string())
            }
        };
        permitted.then_some(WakeTarget(url))
    }

    /// Whether the adapter must refuse host names that resolve to
    /// non-public addresses.
    pub fn public_only(&self) -> bool {
        !matches!(self, Self::Dev)
    }
}

fn literal_is_public(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(_) => true,
        Host::Ipv4(ip) => is_public(IpAddr::V4(*ip)),
        Host::Ipv6(ip) => is_public(IpAddr::V6(*ip)),
    }
}

/// Whether `ip` is an address on the public internet, as opposed to this
/// machine, its LAN, or a reserved range. (`IpAddr::is_global` is unstable.)
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => v4_is_public(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(mapped) => v4_is_public(mapped),
            None => v6_is_public(ip),
        },
    }
}

fn v4_is_public(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // carrier-grade NAT, 100.64/10
        || a >= 240) // reserved, 240/4
}

fn v6_is_public(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00 // unique local, fc00::/7
        || (first & 0xffc0) == 0xfe80) // link-local, fe80::/10
}

/// A wake URL this relay's policy has agreed to contact. Only
/// [`WakePolicy::target`] makes one.
#[derive(Clone, PartialEq, Eq)]
pub struct WakeTarget(Url);

impl WakeTarget {
    pub fn url(&self) -> &Url {
        &self.0
    }

    /// The host alone, for logs. The path carries a push token.
    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or("")
    }
}

/// Redacted like `WakeUrl`: the path carries a push token.
impl std::fmt::Debug for WakeTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WakeTarget({})", self.host())
    }
}

/// What became of one wake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeOutcome {
    Sent,
    /// The far end says this URL will never work again (`410 Gone`): the
    /// push token behind it is dead. The relay forgets the URL.
    Gone,
    /// Anything else. Not retried.
    Failed(String),
}

/// The port: send one content-free wake.
pub trait Wake: Send + Sync + 'static {
    fn wake(&self, target: &WakeTarget) -> impl Future<Output = WakeOutcome> + Send;
}

/// A deposit that was newly stored in a mailbox, as the mailbox domain
/// reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Landed {
    pub mailbox: PublicKey,
    pub cursor: u64,
}

/// Decides when a landed deposit warrants a wake, and sends it.
///
/// - No live connection for the mailbox: wake at once.
/// - A live connection: give it `grace` to drain, and wake only if the
///   deposit is still there.
/// - One task per mailbox at a time. A deposit that lands while one is
///   pending is covered by it; once the earlier deposits are drained the
///   task turns to the newer ones, so each gets its own full grace.
/// - Best-effort: a failed wake is logged and dropped.
pub struct WakeScheduler<S, A, K, C> {
    service: Arc<MailboxService<S, A>>,
    wake: K,
    clock: C,
    grace: Duration,
    /// Mailboxes with a task running, each with the newest cursor that has
    /// landed for it so far.
    pending: Mutex<HashMap<PublicKey, u64>>,
}

impl<S, A, K, C> std::fmt::Debug for WakeScheduler<S, A, K, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakeScheduler")
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

impl<S: MailboxStore, A: Admission, K: Wake, C: Clock> WakeScheduler<S, A, K, C> {
    pub fn new(
        service: Arc<MailboxService<S, A>>,
        wake: K,
        clock: C,
        grace: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            wake,
            clock,
            grace,
            pending: Mutex::default(),
        })
    }

    /// Note a deposit that just landed. `live` is whether its mailbox had a
    /// live connection at that moment (which the edge has just nudged).
    pub fn landed(self: &Arc<Self>, landed: Landed, live: bool) {
        {
            let mut pending = self.pending.lock().expect("pending wakes lock");
            if let Some(newest) = pending.get_mut(&landed.mailbox) {
                *newest = (*newest).max(landed.cursor);
                return;
            }
            pending.insert(landed.mailbox, landed.cursor);
        }
        tokio::spawn(self.clone().run(landed, live));
    }

    async fn run(self: Arc<Self>, landed: Landed, live: bool) {
        let mailbox = landed.mailbox;
        let mut through = landed.cursor;
        let mut wait = live;
        loop {
            let woke = match self.service.wake_target(mailbox).await {
                Ok(Some(target)) => {
                    if wait {
                        self.clock.sleep(self.grace).await;
                    }
                    self.wake_if_undrained(mailbox, through, &target).await
                }
                // No wake URL (or none policy accepts): nothing to wait for.
                Ok(None) => true,
                Err(error) => {
                    tracing::warn!(%error, "could not read a mailbox's wake URL");
                    true
                }
            };
            let mut pending = self.pending.lock().expect("pending wakes lock");
            let newest = pending.get(&mailbox).copied().unwrap_or(through);
            if !woke && newest > through {
                // Drained through `through`, but more has landed since.
                through = newest;
                wait = true;
                continue;
            }
            pending.remove(&mailbox);
            return;
        }
    }

    /// True if a wake was attempted.
    async fn wake_if_undrained(
        &self,
        mailbox: PublicKey,
        through: u64,
        target: &WakeTarget,
    ) -> bool {
        match self.service.undrained_through(mailbox, through).await {
            Ok(true) => {}
            Ok(false) => return false,
            Err(error) => {
                tracing::warn!(%error, "could not check a mailbox for undrained deposits");
                return false;
            }
        }
        let host = target.host();
        match self
            .clock
            .timeout(WAKE_TIMEOUT, self.wake.wake(target))
            .await
        {
            Ok(WakeOutcome::Sent) => tracing::debug!(host, "wake sent"),
            Ok(WakeOutcome::Gone) => {
                tracing::info!(host, "wake URL is gone; forgetting it");
                if let Err(error) = self.service.forget_wake(mailbox).await {
                    tracing::warn!(%error, "could not forget a dead wake URL");
                }
            }
            Ok(WakeOutcome::Failed(error)) => tracing::warn!(host, error, "wake failed"),
            Err(_) => tracing::warn!(host, "wake timed out"),
        }
        true
    }

    /// Resolve once no wake task is running.
    #[cfg(test)]
    async fn settled(&self) {
        while !self.pending.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use zink_protocol::{
        DeviceKey, KeyCommitment, MailboxOp, MailboxRequest, MessageCore, MessageEnvelope,
        Versioned,
    };

    use super::*;
    use crate::admission::OpenToAll;
    use crate::store::InMemoryStore;
    use crate::testutil::{TestClock, test_clock};

    const WAKE_URL: &str = "https://push.example/fcm/token";

    /// Records every wake and answers each with a scripted outcome.
    #[derive(Clone)]
    struct RecordingWake {
        sent: Arc<Mutex<Vec<String>>>,
        outcome: WakeOutcome,
    }

    impl RecordingWake {
        fn answering(outcome: WakeOutcome) -> Self {
            Self {
                sent: Arc::default(),
                outcome,
            }
        }

        fn sent(&self) -> Vec<String> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl Wake for RecordingWake {
        async fn wake(&self, target: &WakeTarget) -> WakeOutcome {
            self.sent.lock().unwrap().push(target.url().to_string());
            self.outcome.clone()
        }
    }

    type Service = MailboxService<InMemoryStore, OpenToAll>;

    struct Rig {
        service: Arc<Service>,
        wakes: Arc<WakeScheduler<InMemoryStore, OpenToAll, RecordingWake, TestClock>>,
        sender: RecordingWake,
        clock: TestClock,
    }

    fn rig_answering(outcome: WakeOutcome) -> Rig {
        let service = Arc::new(MailboxService::new(InMemoryStore::new()));
        let sender = RecordingWake::answering(outcome);
        let clock = test_clock();
        let wakes = WakeScheduler::new(
            service.clone(),
            sender.clone(),
            clock.clone(),
            DEFAULT_WAKE_GRACE,
        );
        Rig {
            service,
            wakes,
            sender,
            clock,
        }
    }

    fn rig() -> Rig {
        rig_answering(WakeOutcome::Sent)
    }

    fn recipient() -> PublicKey {
        DeviceKey::from_seed([2; 32]).public()
    }

    impl Rig {
        async fn register(&self, wake: Option<&str>) {
            let wake = wake.map(|url| WakeUrl::new(url).unwrap());
            self.service
                .handle(
                    recipient(),
                    MailboxRequest::new(MailboxOp::Register { wake }),
                )
                .await;
        }

        /// Deposit a fresh envelope for the recipient; what landed.
        async fn deposit(&self, body: &[u8]) -> Landed {
            let sender = DeviceKey::from_seed([1; 32]);
            let core = MessageCore {
                version: MessageCore::CURRENT,
                conversation: None,
                parents: vec![],
                recipients: vec![recipient()],
                sender: sender.public(),
                seq: 0,
                logical: 0,
                timestamp_ms: 0,
                body: body.to_vec(),
                key_commit: KeyCommitment([0; 32]),
                blob_refs: vec![],
            };
            let request = MailboxRequest::new(MailboxOp::Deposit {
                envelope: Box::new(MessageEnvelope::new(core, &sender)),
            });
            let (_, landed) = self
                .service
                .handle_reporting(sender.public(), request)
                .await;
            landed[0]
        }

        async fn ack(&self, up_to: u64) {
            self.service
                .handle(recipient(), MailboxRequest::new(MailboxOp::Ack { up_to }))
                .await;
        }
    }

    #[tokio::test]
    async fn landed__should_wake_at_once_when_no_connection_is_live() {
        // Given
        let rig = rig();
        rig.register(Some(WAKE_URL)).await;
        let landed = rig.deposit(b"hi").await;

        // When
        rig.wakes.landed(landed, false);
        rig.wakes.settled().await;

        // Then
        assert_eq!(rig.sender.sent(), [WAKE_URL]);
    }

    #[tokio::test]
    async fn landed__should_not_wake_when_a_live_connection_drains_within_the_grace() {
        // Given
        let rig = rig();
        rig.register(Some(WAKE_URL)).await;
        let landed = rig.deposit(b"hi").await;
        rig.wakes.landed(landed, true);
        rig.clock.wait_for_sleepers(1).await;

        // When
        rig.ack(landed.cursor).await;
        rig.clock.advance(DEFAULT_WAKE_GRACE);
        rig.wakes.settled().await;

        // Then
        assert!(rig.sender.sent().is_empty());
    }

    #[tokio::test]
    async fn landed__should_wake_when_a_live_connection_leaves_the_deposit_undrained() {
        // Given
        let rig = rig();
        rig.register(Some(WAKE_URL)).await;
        let landed = rig.deposit(b"hi").await;
        rig.wakes.landed(landed, true);
        rig.clock.wait_for_sleepers(1).await;
        assert!(rig.sender.sent().is_empty());

        // When
        rig.clock.advance(DEFAULT_WAKE_GRACE);
        rig.wakes.settled().await;

        // Then
        assert_eq!(rig.sender.sent(), [WAKE_URL]);
    }

    #[tokio::test]
    async fn landed__should_send_one_wake_for_deposits_that_land_together() {
        // Given
        let rig = rig();
        rig.register(Some(WAKE_URL)).await;
        let first = rig.deposit(b"one").await;
        let second = rig.deposit(b"two").await;

        // When
        rig.wakes.landed(first, true);
        rig.wakes.landed(second, true);
        rig.clock.wait_for_sleepers(1).await;
        rig.clock.advance(DEFAULT_WAKE_GRACE);
        rig.wakes.settled().await;

        // Then
        assert_eq!(rig.sender.sent().len(), 1);
    }

    #[tokio::test]
    async fn landed__should_give_a_later_deposit_its_own_grace_after_the_first_drains() {
        // Given: the first deposit is drained, a second lands mid-grace
        let rig = rig();
        rig.register(Some(WAKE_URL)).await;
        let first = rig.deposit(b"one").await;
        rig.wakes.landed(first, true);
        rig.clock.wait_for_sleepers(1).await;
        rig.ack(first.cursor).await;
        let second = rig.deposit(b"two").await;
        rig.wakes.landed(second, true);

        // When: the first grace ends
        rig.clock.advance(DEFAULT_WAKE_GRACE);
        rig.clock.wait_for_sleepers(1).await;

        // Then: no wake yet, the second deposit is still inside its own
        assert!(rig.sender.sent().is_empty());

        // When: that one ends too, undrained
        rig.clock.advance(DEFAULT_WAKE_GRACE);
        rig.wakes.settled().await;

        // Then
        assert_eq!(rig.sender.sent().len(), 1);
    }

    #[tokio::test]
    async fn landed__should_not_wake_a_mailbox_that_registered_no_wake_url() {
        // Given
        let rig = rig();
        rig.register(None).await;
        let landed = rig.deposit(b"hi").await;

        // When
        rig.wakes.landed(landed, false);
        rig.wakes.settled().await;

        // Then
        assert!(rig.sender.sent().is_empty());
    }

    #[tokio::test]
    async fn landed__should_forget_a_wake_url_the_far_end_reports_gone() {
        // Given
        let rig = rig_answering(WakeOutcome::Gone);
        rig.register(Some(WAKE_URL)).await;
        let first = rig.deposit(b"one").await;
        rig.wakes.landed(first, false);
        rig.wakes.settled().await;

        // When
        let second = rig.deposit(b"two").await;
        rig.wakes.landed(second, false);
        rig.wakes.settled().await;

        // Then: only the first deposit reached for the URL
        assert_eq!(rig.sender.sent().len(), 1);
    }

    fn target(policy: &WakePolicy, url: &str) -> Option<WakeTarget> {
        policy.target(&WakeUrl::new(url).unwrap())
    }

    #[test]
    fn target__should_accept_only_public_https_under_the_public_policy() {
        let policy = WakePolicy::Public;
        assert!(target(&policy, "https://push.example/fcm/t").is_some());
        assert!(target(&policy, "https://93.184.216.34/wake").is_some());
        for refused in [
            "http://push.example/fcm/t",
            "ftp://push.example/t",
            "not a url",
            "https://127.0.0.1/wake",
            "https://10.0.0.7/wake",
            "https://192.168.1.1/wake",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/wake",
            "https://[::1]/wake",
            "https://[fd00::1]/wake",
            "https://[fe80::1]/wake",
            "https://[::ffff:10.0.0.7]/wake",
        ] {
            assert!(target(&policy, refused).is_none(), "{refused}");
        }
    }

    #[test]
    fn target__should_accept_only_listed_hosts_under_a_host_list() {
        let policy = WakePolicy::Hosts(BTreeSet::from(["push.example".to_string()]));
        assert!(target(&policy, "https://push.example/fcm/t").is_some());
        assert!(target(&policy, "https://PUSH.example/fcm/t").is_some());
        assert!(target(&policy, "https://other.example/fcm/t").is_none());
        assert!(target(&policy, "http://push.example/fcm/t").is_none());
    }

    #[test]
    fn target__should_accept_local_http_only_under_the_dev_policy() {
        assert!(target(&WakePolicy::Dev, "http://127.0.0.1:9000/wake").is_some());
        assert!(target(&WakePolicy::Dev, "file:///etc/passwd").is_none());
    }

    #[test]
    fn target__should_accept_nothing_when_off() {
        assert!(target(&WakePolicy::Off, "https://push.example/fcm/t").is_none());
    }
}
