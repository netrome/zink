//! Peer sync edge (D0, D1a): the client's *serving* side — an accepting
//! router on `SYNC_ALPN` answering `get` / `get-successors` from local
//! storage and `who-is` from the contact store, at the peer's discretion
//! (SPEC §5.2/§3.5, `docs/design/sync-primitives.md`,
//! `docs/design/who-is-this.md`). This is the first place the client is a
//! server, not just a dialer. The fetching side (`Client::backfill`) lives
//! in `client`.
//!
//! Since D5 it also *accepts* messages: `Deliver` makes this device its own
//! mailbox while it is online (`docs/design/direct-delivery.md`).

use rand_core::OsRng;
use zink_protocol::{
    ContactRecord, DeviceKey, MAX_GET_KEYS_IDS, MessageEnvelope, MessageId, PublicKey,
    SyncErrorCode, SyncOp, SyncRequest, SyncResponse, SyncResult,
};

use crate::adapters::DefaultStore;
use crate::adapters::system_clock::SystemClock;
use crate::client::Received;
use crate::ports::clock::{Clock, WallClock};
use crate::ports::store::Store;
use crate::ports::transport::{Accept, Inbound, Respond};
use crate::presence::Presence;
use crate::reach::ReachLedger;
use crate::state::ClientState;

/// Where a directly-delivered message goes after it is stored (D5): the
/// edge's live-delivery sink, registered once via
/// `Client::on_direct_delivery`. `OnceLock` because the serving router is
/// spawned during `open` — before any edge could hand over a callback — and
/// because a second registration would silently shadow the first. Absent
/// (never registered), a direct arrival is still stored; only the live
/// notification is missed, and the next drain surfaces it.
pub(crate) type DirectSink =
    std::sync::Arc<std::sync::OnceLock<Box<dyn Fn(Vec<Received>) + Send + Sync>>>;

/// Serves history a peer asks for. Backed by a clone of the client's store —
/// reads only; a served peer is trusted no more than a relay. **Serving gate
/// (D0c): contacts-only.** Serving is discretionary (SPEC §5.2) and this is
/// the discretion: a caller whose key is not in the contact store (and isn't
/// us) gets answers indistinguishable from "don't hold it" — declining and
/// not-having look the same on the wire. Client policy, not protocol.
pub(crate) struct SyncHandler<S = DefaultStore, W = SystemClock, C = SystemClock> {
    state: ClientState<S>,
    /// This device's key: identifies "us" for the gate's self-allowance
    /// (self-dial is trivially "us"; D3 own-device sync rides the same
    /// allowance) and signs the fresh self-record served for a `WhoIs`
    /// about our own key (D1a).
    device: DeviceKey,
    /// Where an accepted `Deliver` is announced (D5).
    sink: DirectSink,
    /// Peers that reached us are reachable (D5) — the send side reads this.
    reach: ReachLedger,
    /// The client's wall clock: stamps reach evidence and first-seen
    /// markers, never read ambiently (ADR 0004).
    wall_clock: W,
    /// Who said "here" (project 13) — the client reads this.
    presence: Presence<C>,
}

impl<S, W, C> SyncHandler<S, W, C> {
    pub(crate) fn new(
        state: ClientState<S>,
        device: DeviceKey,
        sink: DirectSink,
        reach: ReachLedger,
        wall_clock: W,
        presence: Presence<C>,
    ) -> Self {
        Self {
            state,
            device,
            sink,
            reach,
            wall_clock,
            presence,
        }
    }
}

/// Hand-written because `DeviceKey` is secret material — deliberately
/// neither `Clone` nor `Debug`; it must never reach log output.
impl<S: std::fmt::Debug, W, C> std::fmt::Debug for SyncHandler<S, W, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncHandler")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl<S: Store, W: WallClock, C: Clock + Clone> SyncHandler<S, W, C> {
    /// Contacts-only gate, resolved once per connection (the caller's key IS
    /// the authenticated connection key). A peer added as a contact
    /// mid-connection is served on its next connection. The self-allowance
    /// extends to recognized own devices (D3b, multi-device.md §6) — and
    /// only to the *vouched* key of each: extra keys a device record lists
    /// never widen the gate. Local state only; nothing wire-borne.
    async fn serves(&self, caller: PublicKey) -> bool {
        serves(&self.state, self.device.public(), caller).await
    }

    /// The record served for `WhoIs { subject }` (who-is-this.md §4): the
    /// fresh self-record for our own key (`None` — indistinguishable from
    /// not-holding — while the profile is incomplete), a **recognized own
    /// device's** stored record (the D3b mirror rule, multi-device.md §6:
    /// recognizing a device is a willingness to advertise it — and nobody
    /// else can serve a new device's record), else a *user-added* contact's
    /// stored record, as stored. Learned records (D1b) are never re-served
    /// — hop limit 1 is structural — and a contact-store read error fails
    /// closed, like the gate.
    async fn who_is(&self, subject: PublicKey) -> Option<ContactRecord> {
        if subject == self.device.public() {
            return crate::client::build_own_record(&self.device, &self.state).await;
        }
        if let Some((_, record)) = self
            .state
            .recognized_devices()
            .await
            .into_iter()
            .find(|(key, _)| *key == subject)
        {
            return Some(record);
        }
        self.state
            .contacts()
            .await
            .ok()?
            .into_iter()
            .find(|(_, record)| record.keys.contains(&subject))
            .map(|(_, record)| record)
    }

    /// Serve a `GetKeys` re-wrap batch (D3d, multi-device.md §6).
    /// **Narrower than the gate**: recognized own devices only at D3 — a
    /// contact's request declines as `NotHeld`, indistinguishable from not
    /// holding anything (SPEC §5.2 keeps "willingness to re-wrap" at its
    /// narrowest until the recovery flows need more). Per id, capped: held
    /// envelope + a wrap this device can open → a fresh wrap sealed to the
    /// caller's connection key; misses are simply absent.
    async fn get_keys(&self, caller: PublicKey, ids: &[MessageId]) -> SyncResult {
        let own_device = self
            .state
            .recognized_devices()
            .await
            .iter()
            .any(|(key, _)| *key == caller);
        if !own_device {
            return SyncResult::NotHeld;
        }
        let mut wraps = Vec::new();
        for &id in ids.iter().take(MAX_GET_KEYS_IDS) {
            let Some(envelope) = self.state.find_envelope(id).await else {
                continue;
            };
            if let Ok(wrap) = envelope.rewrap(&self.device, caller, &mut OsRng) {
                wraps.push((id, wrap));
            }
        }
        SyncResult::Wraps { wraps }
    }

    /// Accept a directly-delivered envelope (D5, direct-delivery.md §3–4).
    ///
    /// **No new trust.** A dialer is trusted no more than a relay: the
    /// envelope must carry the version this client speaks, hash-and-signature
    /// verify, and actually be addressed to us — otherwise a contact could
    /// push arbitrary history into our store, which not even our own relay
    /// can do (it indexes deposits per recipient key). The body must open
    /// too, mirroring the mailbox drain: an envelope we can't read is either
    /// a wrap bug or hostile, and storing it either way is a spam sink.
    ///
    /// **`Stored` means durably stored.** The sender skips its mailbox
    /// deposit on this ack (§3), so returning it before the write lands
    /// would lose the message with no fallback copy. Every decline is a bare
    /// `NotHeld` — the sender only needs "not stored", and a peer's reasons
    /// are nobody else's business (SPEC §5.2).
    async fn accept_delivery(&self, serves: bool, envelope: MessageEnvelope) -> SyncResult {
        if !serves {
            // Gate as for history (D0c): a stranger's push falls back to
            // their mailbox deposit, where the relay's caps (C0) and the
            // parked quarantine view are the policy for unknown senders.
            tracing::debug!("declining a direct delivery from a non-contact");
            return SyncResult::NotHeld;
        }
        if !envelope.version_supported() {
            tracing::warn!("declining a direct delivery with an unsupported version");
            return SyncResult::NotHeld;
        }
        if envelope.verify().is_err() {
            tracing::warn!("declining an unverifiable direct delivery");
            return SyncResult::NotHeld;
        }
        if !envelope.core.recipients.contains(&self.device.public()) {
            tracing::warn!("declining a direct delivery not addressed to us");
            return SyncResult::NotHeld;
        }
        let body = envelope.open(&self.device);
        if body.is_err() {
            tracing::warn!("declining a direct delivery this device cannot open");
            return SyncResult::NotHeld;
        }
        // Idempotent: a re-delivery of something already held rewrites the
        // same bytes and acks again, exactly like a repeated deposit.
        if let Err(error) =
            crate::client::remember(&self.state, &envelope, self.wall_clock.now_ms()).await
        {
            tracing::warn!(%error, "direct delivery failed to store; declining");
            return SyncResult::NotHeld;
        }
        tracing::info!("stored a direct delivery");
        if let Some(sink) = self.sink.get() {
            sink(vec![Received {
                envelope,
                // No relay was involved — blobs resolve through our own
                // home relays' caches, where the sender pushed them.
                relay: None,
                body,
            }]);
        }
        SyncResult::Stored
    }
}

impl<S: Store, W: WallClock, C: Clock + Clone> SyncHandler<S, W, C> {
    /// Answer one inbound request. The caller's key is authenticated by the
    /// transport (`Inbound::peer`); the contacts-only gate resolves against
    /// it per request, so a peer added as a contact is served immediately.
    async fn handle<R: Respond>(&self, inbound: Inbound<R>) {
        let caller = inbound.peer;
        let serves = self.serves(caller).await;
        if !serves {
            tracing::debug!("sync request from a non-contact; serving nothing");
        } else {
            // A peer that reached us can be reached (D5): our next send to it
            // is worth a real dial budget rather than a token probe. Only for
            // peers we serve — a stranger's connection is not our business.
            self.reach.note_seen(&caller, self.wall_clock.now_ms());
        }
        let request = SyncRequest::try_from_bytes(&inbound.frame).ok();
        let result = match request.map(|r| r.op) {
            Some(SyncOp::Get { id }) => {
                let held = match serves {
                    true => self.state.find_envelope(id).await,
                    false => None,
                };
                match held {
                    Some(envelope) => SyncResult::Envelope {
                        envelope: Box::new(envelope),
                    },
                    None => SyncResult::NotHeld,
                }
            }
            Some(SyncOp::GetSuccessors { id }) => SyncResult::Successors {
                ids: if serves {
                    self.state.successors(id).await
                } else {
                    Vec::new()
                },
            },
            Some(SyncOp::WhoIs { key }) => {
                let record = match serves {
                    true => self.who_is(key).await,
                    false => None,
                };
                match record {
                    Some(record) => SyncResult::Known {
                        record: Box::new(record),
                        // This device's OWN issued claims about the
                        // subject (D4a) — the name vouch and the avatar
                        // share (S5) — never anything learned or
                        // relayed: hop limit 1 is structural.
                        endorsements: self
                            .state
                            .vouch_for(&key)
                            .await
                            .into_iter()
                            .chain(self.state.avatar_share_for(&key).await)
                            .collect(),
                    },
                    None => SyncResult::NotHeld,
                }
            }
            Some(SyncOp::GetKeys { ids }) => self.get_keys(caller, &ids).await,
            Some(SyncOp::Deliver { envelope }) => self.accept_delivery(serves, *envelope).await,
            Some(SyncOp::Here { ttl_secs }) => {
                // The gate that decides whose presence we keep is the one
                // that decides whom we serve; a stranger's ping is only
                // passed to the edge (presence.md §4). One answer for all.
                self.presence.hear(caller, serves, ttl_secs);
                SyncResult::Noted
            }
            None => SyncResult::Error {
                code: SyncErrorCode::Malformed,
            },
        };
        if let Err(error) = inbound
            .reply
            .respond(&SyncResponse::new(result).to_bytes())
            .await
        {
            tracing::debug!(%error, "sync response failed to send");
        }
    }
}

/// The serving gate (D0c), shared with the blob side (project 10): us, a
/// recognized own device's vouched key, or any key of a user-added contact.
/// A contact-store read error fails closed.
pub(crate) async fn serves<S: Store>(
    state: &ClientState<S>,
    me: PublicKey,
    caller: PublicKey,
) -> bool {
    caller == me
        || state
            .recognized_devices()
            .await
            .iter()
            .any(|(key, _)| *key == caller)
        || state
            .contacts()
            .await
            .unwrap_or_default()
            .iter()
            .any(|(_, record)| record.keys.contains(&caller))
}

/// The client's serving side, as a loop over the `Accept` port: pull each
/// inbound request, answer it on its own task — requests from different
/// connections must not serialize behind one slow store write, which is the
/// concurrency the router gave the pre-port handler. Ends when the
/// transport closes (`accept` yields `None`).
pub(crate) async fn serve<A: Accept, S: Store, W: WallClock, C: Clock + Clone>(
    accept: A,
    handler: SyncHandler<S, W, C>,
) {
    let handler = std::sync::Arc::new(handler);
    while let Some(inbound) = accept.accept().await {
        let handler = handler.clone();
        n0_future::task::spawn(async move { handler.handle(inbound).await });
    }
}
