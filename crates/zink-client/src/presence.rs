//! Presence (project 13, `docs/design/presence.md`): which contact keys have
//! said "here" recently, and which strangers the edge was told about.
//!
//! Presence is volunteered — a peer sends `SyncOp::Here` — and believed only
//! for the TTL it names, counted on **our** monotonic clock. Everything here
//! is in memory: that a peer was here is a fact about *now*, so a fresh
//! process knows nobody is online.
//!
//! Two tables with different jobs. `online` holds contact keys and is what a
//! dot is drawn from. `strangers` holds nothing about a stranger but "the
//! edge heard about this key at T": it exists only to coalesce reports, and
//! it is bounded, so fresh keys can neither grow memory nor flood the edge.
//!
//! The ledger holds no clock (as `crate::reach`): every method takes `now`
//! as data. [`Presence`] is the ledger plus the clock and the edge's sink —
//! the part that turns a table change into an event, and an expiry into one.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use zink_protocol::PublicKey;

use crate::ports::clock::{Clock, Instant};

/// How often a foregrounded client says "here" — and so also how often one
/// stranger is worth telling the edge about.
pub(crate) const PING_INTERVAL: Duration = Duration::from_secs(30);

/// The TTL a ping names: two and a half intervals, so one lost ping does not
/// drop the dot.
pub(crate) const HERE_TTL_SECS: u32 = 75;

/// How long a ping waits for its answer. A connection can zombify — held
/// open, answering nothing — and a round must not hang on it.
pub(crate) const ANSWER_DEADLINE: Duration = Duration::from_secs(5);

/// How long leaving the foreground waits to say "gone" — a courtesy: the
/// TTL clears the dot anyway.
pub(crate) const GONE_DEADLINE: Duration = Duration::from_secs(2);

/// The longest a `Here` is believed, whatever TTL it names: a peer cannot
/// pin itself online.
pub(crate) const MAX_TTL: Duration = Duration::from_secs(120);

/// Capacity of the stranger set. Past it, new keys go unreported until
/// entries age out — so someone with many keys can hide a real newcomer for
/// up to one `PING_INTERVAL`, after which the newcomer's next ping reports.
/// A report is a hint, never the only way to be noticed.
pub(crate) const MAX_STRANGERS: usize = 256;

/// What the edge is told about presence (`Client::on_presence`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceEvent {
    /// A stored contact's key said "here" and was not already online.
    Online(PublicKey),
    /// A contact's key stopped being online: it said "gone", or its TTL ran
    /// out.
    Offline(PublicKey),
    /// A key that is no contact of ours said "here". Nothing is kept about
    /// it and no dot can result; what it is worth is the edge's call. At
    /// most one per key per `PING_INTERVAL`.
    Stranger(PublicKey),
}

/// The edge's sink, registered once (`OnceLock`, as `sync::DirectSink`).
type Sink = Arc<OnceLock<Box<dyn Fn(PresenceEvent) + Send + Sync>>>;

/// One lit key. `epoch` names the lighting, so the watcher of an earlier
/// one (the key said "gone", then "here" again) can tell it was superseded.
#[derive(Clone, Copy)]
struct Lit {
    until: Instant,
    epoch: u64,
}

#[derive(Default)]
struct Tables {
    online: BTreeMap<PublicKey, Lit>,
    /// Key → when the edge was last told about it.
    strangers: BTreeMap<PublicKey, Instant>,
    next_epoch: u64,
}

/// The sender's switch (`Client::set_foreground`) and the ping loop's wake-up
/// call. A nudge that arrives while the loop is busy is kept, not lost: the
/// loop's next wait returns at once.
#[derive(Clone, Default)]
pub(crate) struct Foreground(Arc<ForegroundState>);

#[derive(Default)]
struct ForegroundState {
    on: std::sync::atomic::AtomicBool,
    wake: tokio::sync::Notify,
}

impl Foreground {
    pub(crate) fn set(&self, on: bool) {
        self.0.on.store(on, std::sync::atomic::Ordering::SeqCst);
        self.nudge();
    }

    pub(crate) fn is_on(&self) -> bool {
        self.0.on.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Something the loop should act on now changed.
    pub(crate) fn nudge(&self) {
        self.0.wake.notify_one();
    }

    pub(crate) async fn nudged(&self) {
        self.0.wake.notified().await;
    }
}

/// What the watcher of one lighting should do next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Sweep {
    /// Still lit: look again after this long.
    Wait(Duration),
    /// The TTL ran out; the key is now cleared.
    Expired,
    /// Cleared or re-lit since — someone else owns the key's fate.
    Superseded,
}

#[derive(Clone, Default)]
pub(crate) struct PresenceLedger(Arc<Mutex<Tables>>);

impl PresenceLedger {
    /// A contact key said "here" for `ttl`. `Some(epoch)` when that lit it —
    /// the caller owes a watcher for that epoch; `None` when it only renewed
    /// a key already lit. The latest statement wins, shorter or longer.
    pub(crate) fn note_here(&self, key: &PublicKey, ttl: Duration, now: Instant) -> Option<u64> {
        let until = now.checked_add(ttl)?;
        let mut tables = self.tables();
        if let Some(lit) = tables.online.get_mut(key) {
            lit.until = until;
            return None;
        }
        // Only ever compared for equality against live entries, so wrapping
        // is the meaning, not an accident.
        tables.next_epoch = tables.next_epoch.wrapping_add(1);
        let epoch = tables.next_epoch;
        tables.online.insert(*key, Lit { until, epoch });
        Some(epoch)
    }

    /// A contact key said "gone". True if that cleared it.
    pub(crate) fn note_gone(&self, key: &PublicKey) -> bool {
        self.tables().online.remove(key).is_some()
    }

    /// The watcher's question for the lighting `epoch` of `key`.
    pub(crate) fn sweep(&self, key: &PublicKey, epoch: u64, now: Instant) -> Sweep {
        let mut tables = self.tables();
        match tables.online.get(key) {
            Some(lit) if lit.epoch == epoch => match lit.until.checked_duration_since(now) {
                Some(left) if !left.is_zero() => Sweep::Wait(left),
                _ => {
                    tables.online.remove(key);
                    Sweep::Expired
                }
            },
            _ => Sweep::Superseded,
        }
    }

    /// The keys online at `now` — judged against the TTL itself, so the
    /// answer never depends on whether a watcher has run yet.
    pub(crate) fn online(&self, now: Instant) -> Vec<PublicKey> {
        self.tables()
            .online
            .iter()
            .filter(|(_, lit)| lit.until > now)
            .map(|(key, _)| *key)
            .collect()
    }

    /// A non-contact key said "here". True if the edge should hear of it:
    /// not reported within the last `PING_INTERVAL`, and room in the set.
    pub(crate) fn note_stranger(&self, key: &PublicKey, now: Instant) -> bool {
        let mut tables = self.tables();
        tables.strangers.retain(|_, told| {
            now.checked_duration_since(*told)
                .is_some_and(|age| age < PING_INTERVAL)
        });
        if tables.strangers.contains_key(key) || tables.strangers.len() >= MAX_STRANGERS {
            return false;
        }
        tables.strangers.insert(*key, now);
        true
    }

    /// The tables hold plain data, valid after any panic mid-update.
    fn tables(&self) -> MutexGuard<'_, Tables> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The ledger with a clock and the edge's sink: shared by the serving side,
/// which hears pings, and the client, which answers "who is online".
#[derive(Clone)]
pub(crate) struct Presence<C> {
    ledger: PresenceLedger,
    sink: Sink,
    clock: C,
}

impl<C: Clock + Clone> Presence<C> {
    pub(crate) fn new(clock: C) -> Self {
        Self {
            ledger: PresenceLedger::default(),
            sink: Sink::default(),
            clock,
        }
    }

    /// Register the edge's sink. False if one was already registered (the
    /// first stays).
    pub(crate) fn register(&self, sink: Box<dyn Fn(PresenceEvent) + Send + Sync>) -> bool {
        self.sink.set(sink).is_ok()
    }

    pub(crate) fn online(&self) -> Vec<PublicKey> {
        self.ledger.online(self.clock.now())
    }

    /// `key` — authenticated by the transport — said "here" for `ttl_secs`
    /// (0 = "gone"). `contact` is the caller's answer to "is this a key we
    /// keep presence for"; the gate itself is not decided here.
    pub(crate) fn hear(&self, key: PublicKey, contact: bool, ttl_secs: u32) {
        let now = self.clock.now();
        let ttl = Duration::from_secs(u64::from(ttl_secs)).min(MAX_TTL);
        if !contact {
            // A stranger's "gone" is not news: there was nothing to clear.
            if !ttl.is_zero() && self.ledger.note_stranger(&key, now) {
                self.tell(PresenceEvent::Stranger(key));
            }
            return;
        }
        if ttl.is_zero() {
            if self.ledger.note_gone(&key) {
                self.tell(PresenceEvent::Offline(key));
            }
            return;
        }
        if let Some(epoch) = self.ledger.note_here(&key, ttl, now) {
            self.tell(PresenceEvent::Online(key));
            // One watcher per lighting, however often the key renews.
            // Detached: it holds this handle and nothing of the client's.
            drop(n0_future::task::spawn(self.clone().watch(key, epoch)));
        }
    }

    /// Sleep until the lighting `epoch` of `key` runs out, following its
    /// renewals, and say so when it does.
    async fn watch(self, key: PublicKey, epoch: u64) {
        loop {
            match self.ledger.sweep(&key, epoch, self.clock.now()) {
                Sweep::Wait(left) => self.clock.sleep(left).await,
                Sweep::Expired => return self.tell(PresenceEvent::Offline(key)),
                Sweep::Superseded => return,
            }
        }
    }

    fn tell(&self, event: PresenceEvent) {
        if let Some(sink) = self.sink.get() {
            sink(event);
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::ports::clock::TestClock;

    const TTL: Duration = Duration::from_secs(75);

    fn key(byte: u8) -> PublicKey {
        PublicKey([byte; 32])
    }

    /// A fabricated timeline: `at(n)` is `n` seconds in.
    fn timeline() -> impl Fn(u64) -> Instant {
        let start = TestClock::new().now();
        move |secs| start + Duration::from_secs(secs)
    }

    #[test]
    fn note_here__should_light_a_key_until_its_ttl_passes() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();

        // When
        ledger.note_here(&key(1), TTL, at(0));

        // Then
        assert_eq!(ledger.online(at(74)), vec![key(1)]);
        assert_eq!(ledger.online(at(75)), vec![]);
    }

    #[test]
    fn note_here__should_count_only_the_first_ping_as_lighting_the_key() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();

        // When
        let first = ledger.note_here(&key(1), TTL, at(0));
        let renewal = ledger.note_here(&key(1), TTL, at(30));

        // Then
        assert!(first.is_some());
        assert_eq!(renewal, None);
        assert_eq!(ledger.online(at(104)), vec![key(1)]);
    }

    #[test]
    fn note_gone__should_clear_a_lit_key_once() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();
        ledger.note_here(&key(1), TTL, at(0));

        // When
        let cleared = ledger.note_gone(&key(1));
        let again = ledger.note_gone(&key(1));

        // Then
        assert!(cleared);
        assert!(!again);
        assert_eq!(ledger.online(at(1)), vec![]);
    }

    #[test]
    fn sweep__should_follow_a_renewal_and_expire_the_key_once() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();
        let epoch = ledger.note_here(&key(1), TTL, at(0)).unwrap();
        ledger.note_here(&key(1), TTL, at(30));

        // When
        let at_first_deadline = ledger.sweep(&key(1), epoch, at(75));
        let at_renewed_deadline = ledger.sweep(&key(1), epoch, at(105));
        let after = ledger.sweep(&key(1), epoch, at(106));

        // Then
        assert_eq!(at_first_deadline, Sweep::Wait(Duration::from_secs(30)));
        assert_eq!(at_renewed_deadline, Sweep::Expired);
        assert_eq!(after, Sweep::Superseded);
    }

    #[test]
    fn sweep__should_leave_a_key_relit_since_to_its_new_watcher() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();
        let first = ledger.note_here(&key(1), TTL, at(0)).unwrap();
        ledger.note_gone(&key(1));
        let second = ledger.note_here(&key(1), TTL, at(10)).unwrap();

        // When
        let stale = ledger.sweep(&key(1), first, at(200));
        let current = ledger.sweep(&key(1), second, at(200));

        // Then
        assert_eq!(stale, Sweep::Superseded);
        assert_eq!(current, Sweep::Expired);
    }

    #[test]
    fn note_stranger__should_report_a_key_once_per_interval() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();

        // When
        let first = ledger.note_stranger(&key(1), at(0));
        let within = ledger.note_stranger(&key(1), at(29));
        let next_interval = ledger.note_stranger(&key(1), at(30));

        // Then
        assert!(first);
        assert!(!within);
        assert!(next_interval);
    }

    #[test]
    fn note_stranger__should_report_no_new_key_while_the_set_is_full() {
        // Given
        let at = timeline();
        let ledger = PresenceLedger::default();
        for n in 0..MAX_STRANGERS {
            let mut bytes = [0; 32];
            bytes[..8].copy_from_slice(&u64::try_from(n).unwrap().to_le_bytes());
            assert!(ledger.note_stranger(&PublicKey(bytes), at(0)));
        }
        let newcomer = key(0xEE);

        // When
        let while_full = ledger.note_stranger(&newcomer, at(1));
        let once_aged_out = ledger.note_stranger(&newcomer, at(30));

        // Then
        assert!(!while_full);
        assert!(once_aged_out);
    }
}
