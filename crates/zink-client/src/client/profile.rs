//! The profile: this device's public identity — display name, home relays,
//! the published self-record, registration at the home mailboxes, and the
//! avatar flows (D1d). `my_record` publishes exactly what the sync handler
//! serves for a who-is about our own key (`build_own_record` — the two
//! can't drift).

use rand_core::OsRng;
use zink_protocol::{
    Attestation, BlobHash, Claim, ContactRecord, DeviceKey, EncryptedBlob, PublicKey, RelayEntry,
    SignedAttestation, Versioned, open_avatar, seal_avatar,
};

use crate::error::Error;
use crate::ports::clock::{Clock, WallClock};
use crate::ports::rng::{Draw, Mint};
use crate::ports::store::Store;
use crate::ports::transport::Transport;
use crate::state::ClientState;
use crate::{blobs, net};

use super::Client;

/// What `set_avatar` accomplished (D1d).
pub struct AvatarReceipt {
    /// The ciphertext's content address — what relays cache and serve.
    pub hash: BlobHash,
    /// The claim's supersession counter (bumped per avatar change).
    pub revision: u64,
    /// Home relays that took the push just now. 0 = fetchable by no one
    /// until a later `push_avatar` succeeds — set, but not yet published.
    pub pushed_relays: usize,
}

impl<C: Clock, W: WallClock, N: Transport, R: Draw + Mint, S: Store> Client<C, W, N, R, S> {
    /// Set this device's display name and home relays — what `my_record`
    /// publishes and what `recv` drains by default. Each relay is the spec
    /// `zink-relay` prints: `<endpoint-id>@<ip:port>[#<relay-url>]` — the
    /// mailbox dial string, plus the same service's iroh relay URL, which
    /// makes this device reachable by key (D0b; applied at the next open,
    /// since the endpoint's relay transport is fixed at bind time).
    pub async fn set_profile(&self, name: &str, relays: &[String]) -> Result<(), Error> {
        if name.trim().is_empty() {
            return Err(Error::ProfileIncomplete("name must not be empty"));
        }
        let entries: Vec<RelayEntry> = relays.iter().map(|s| RelayEntry::from_spec(s)).collect();
        for entry in &entries {
            crate::adapters::iroh::parse_dial(&entry.mailbox)?;
            if let Some(url) = &entry.relay_url {
                crate::adapters::iroh::parse_relay_url(url)?;
            }
        }
        // A rename supersedes the previous name attestation (SPEC §3.2):
        // bump the persisted revision so receivers holding both claims have
        // a winner. Only *name* changes bump — the counter is scoped per
        // claim-kind; relay changes order by receipt time instead (D1b).
        if let Some(previous) = self.state.profile_name().await
            && previous != name.trim()
        {
            self.state
                .save_profile_revision(self.state.profile_revision().await + 1)
                .await?;
        }
        let previous = self.home_relay_urls().await?;
        self.state.save_profile(name.trim(), &entries).await?;
        // Home the RUNNING endpoint (De5): the relay transport is always
        // bound (net::bind_endpoint), so map changes apply immediately —
        // a profile save no longer needs a restart to take effect.
        let next = self.home_relay_urls().await?;
        for url in next.iter().filter(|url| !previous.contains(url)) {
            self.transport
                .insert_relay(url)
                .await
                .map_err(|e| Error::InvalidInput(e.to_string()))?;
        }
        for url in previous.iter().filter(|url| !next.contains(url)) {
            self.transport.remove_relay(url).await;
        }
        Ok(())
    }

    /// The profile's home-relay URLs (entries without one skipped),
    /// normalized through the parser so `set_profile`'s diff compares the
    /// way the endpoint's relay map does — not raw string spellings.
    async fn home_relay_urls(&self) -> Result<Vec<String>, Error> {
        self.state
            .home_relay_entries()
            .await
            .iter()
            .filter_map(|entry| entry.relay_url.as_deref())
            .map(|url| crate::adapters::iroh::parse_relay_url(url).map(|url| url.to_string()))
            .collect()
    }

    pub async fn profile_name(&self) -> Option<String> {
        self.state.profile_name().await
    }

    /// Set this device's label — the device qualifier beside the person
    /// name ("phone", "laptop"; SPEC §3.2 `DeviceLabel`). Optional, and
    /// superseded independently of the name: a relabel bumps its own
    /// revision, a rename never touches it.
    pub async fn set_device_label(&self, label: &str) -> Result<(), Error> {
        let label = label.trim();
        if label.is_empty() {
            return Err(Error::InvalidInput("device label must not be empty".into()));
        }
        let revision = match self.state.device_label_meta().await {
            Some((previous, revision)) if previous == label => revision,
            Some((_, revision)) => revision + 1,
            None => 0,
        };
        self.state.save_device_label(label, revision).await
    }

    pub async fn device_label(&self) -> Option<String> {
        self.state.device_label_meta().await.map(|(label, _)| label)
    }

    /// The home relays — what the mailbox paths (recv, subscribe,
    /// register) dial.
    pub async fn home_relays(&self) -> Vec<RelayEntry> {
        self.state.home_relay_entries().await
    }

    /// The home relays as full specs (`dial[#relay-url]`) — the round-trip
    /// form: what an edge shows in a profile form and feeds back into
    /// `set_profile`.
    pub async fn home_relay_specs(&self) -> Vec<String> {
        self.state
            .home_relay_entries()
            .await
            .iter()
            .map(RelayEntry::to_spec)
            .collect()
    }

    /// This device's ContactRecord: key, self-attested name, home relays.
    /// The QR/paste payload is `record.to_qr_string()`.
    pub async fn my_record(&self) -> Result<ContactRecord, Error> {
        if self.state.profile_name().await.is_none() {
            return Err(Error::ProfileIncomplete("set a profile name first"));
        }
        build_own_record(&self.device, &self.state)
            .await
            .ok_or(Error::ProfileIncomplete("set a home relay first"))
    }

    /// Ensure a mailbox exists on every home relay. Called when publishing
    /// a record: anyone who scans it must be able to deposit immediately —
    /// a record that names a relay where you have no mailbox is a lie.
    ///
    /// **All-or-error**, for that reason: any relay's failure is reported,
    /// though every reachable relay still gets its mailbox (see
    /// `register_at`).
    pub async fn register_at_home_relays(&self) -> Result<(), Error> {
        let home = self.state.home_relay_entries().await;
        self.register_at(&home)
            .await
            .into_iter()
            .collect::<Result<Vec<()>, Error>>()?;
        Ok(())
    }

    /// Ask each of `relays` for a mailbox: one outcome per relay, in the
    /// order given. The relays need not be home relays — this is also how
    /// a relay is tried *before* it becomes one (a relay may refuse:
    /// `Error::MailboxRefused`). Saves nothing.
    ///
    /// Concurrent (De6d): one deadline for n relays instead of n, and a
    /// dead relay does not keep the others from being asked.
    pub async fn register_at(&self, relays: &[RelayEntry]) -> Vec<Result<(), Error>> {
        let registrations = relays.iter().map(|relay| async move {
            let connection = net::connect(
                &self.transport,
                relay,
                zink_protocol::MAILBOX_ALPN,
                self.config.connect_timeout,
                &self.clock,
            )
            .await?;
            net::register(&connection, relay, self.wake_url().as_ref()).await
        });
        n0_future::join_all(registrations).await
    }

    /// Set this device's avatar (D1d, who-is-this.md §8): encrypt once
    /// with a fresh key, cache the ciphertext locally (rendering our own
    /// avatar must survive relay TTLs), persist the claim materials at the
    /// next supersession revision, and push the ciphertext to the home
    /// relays. The image should arrive edge-downscaled; the size cap here
    /// is a backstop, not the policy. Republish the record (QR /
    /// `who-is`) for contacts to pick the new claim up.
    pub async fn set_avatar(&self, image: Vec<u8>) -> Result<AvatarReceipt, Error> {
        const MAX_AVATAR_BYTES: usize = 512 * 1024;
        if image.is_empty() {
            return Err(Error::InvalidInput("empty avatar image".into()));
        }
        if image.len() > MAX_AVATAR_BYTES {
            return Err(Error::InvalidInput(format!(
                "avatar too large ({} bytes; max {MAX_AVATAR_BYTES})",
                image.len()
            )));
        }
        let (blob, key) = seal_avatar(&image, &mut OsRng);
        self.state.save_blob(&blob.hash, &blob.bytes).await?;
        let revision = self
            .state
            .avatar_meta()
            .await
            .map(|(_, _, revision)| revision + 1)
            .unwrap_or(0);
        self.state
            .save_avatar_meta(&blob.hash, &key, revision)
            .await?;
        Ok(AvatarReceipt {
            hash: blob.hash,
            revision,
            pushed_relays: self.push_avatar().await,
        })
    }

    /// Push the current avatar ciphertext — own (D1d) and every issued
    /// avatar share's (S5) — to every home relay (relays dedup by hash).
    /// Run at publish, and re-run by long-lived edges on startup: relay
    /// caches expire (30-day TTL), and the publisher's push is the only
    /// source others can fetch from. Best-effort per relay; returns how
    /// many relays took the batch.
    pub async fn push_avatar(&self) -> usize {
        let hashes = self
            .state
            .avatar_meta()
            .await
            .map(|(hash, _, _)| hash)
            .into_iter()
            .chain(
                self.state
                    .issued_avatar_shares()
                    .await
                    .into_iter()
                    .filter_map(|signed| match signed.attestation.claim {
                        Claim::Avatar { hash, .. } => Some(hash),
                        _ => None,
                    }),
            );
        let mut blobs: Vec<EncryptedBlob> = Vec::new();
        for hash in hashes {
            if let Some(bytes) = self.state.load_blob(&hash).await {
                blobs.push(EncryptedBlob { hash, bytes });
            }
        }
        if blobs.is_empty() {
            return 0;
        }
        let mut pushed = 0;
        for relay in self.state.home_relay_entries().await {
            match blobs::push_blobs(
                &self.transport,
                &relay,
                &blobs,
                self.config.connect_timeout,
                &self.clock,
            )
            .await
            {
                Ok(()) => pushed += 1,
                Err(error) => {
                    tracing::warn!(relay = relay.mailbox, %error, "avatar push failed")
                }
            }
        }
        pushed
    }

    /// Set a local avatar override for a contact (U6, my lens): a photo *I*
    /// chose, stored plaintext on this device only — never published, never
    /// a claim — unless a share stands (S5): then the new photo re-shares
    /// at the next revision, so what friends fetch is what the toggle says
    /// it is. Wins over the resolved self-claim in `avatar`.
    pub async fn set_local_avatar(&self, key: PublicKey, image: Vec<u8>) -> Result<(), Error> {
        if image.len() > 512 * 1024 {
            return Err(Error::InvalidInput("image too large (max 512 KiB)".into()));
        }
        self.state.save_local_avatar(&key, &image).await?;
        if self.state.avatar_share_for(&key).await.is_some() {
            self.share_avatar(key).await?;
        }
        Ok(())
    }

    /// Drop the local avatar override — `avatar` falls back to the
    /// self-claim. A standing share is withdrawn with it: a photo no
    /// longer held cannot honestly stay shared.
    pub async fn clear_local_avatar(&self, key: PublicKey) {
        self.state.remove_local_avatar(&key).await;
        self.state.remove_avatar_share(&key).await;
    }

    /// Share my photo of a contact with friends who ask about them
    /// (project 7 S5): seal the local override with a fresh key (§8
    /// key-in-claim — hash and key ride the signed attestation), store the
    /// claim beside the name vouch, push the ciphertext to the home relays
    /// (C3a: the publisher's own caches are where fetchers look).
    /// **Explicit**, like the vouch — nothing shares on set; the honest
    /// copy lives at the edge. Contacts only: endorsements only ever ride
    /// `Known` answers, which the serving gate limits to stored contacts.
    pub async fn share_avatar(&self, subject: PublicKey) -> Result<u64, Error> {
        let held = self
            .state
            .contacts()
            .await?
            .iter()
            .any(|(_, record)| record.keys.contains(&subject));
        if !held {
            return Err(Error::InvalidInput(
                "not a contact — add them before sharing a photo of them".into(),
            ));
        }
        let Some(image) = self.state.local_avatar(&subject).await else {
            return Err(Error::InvalidInput(
                "no photo of them set — choose one first".into(),
            ));
        };
        let (blob, key) = seal_avatar(&image, &mut OsRng);
        let revision = self
            .state
            .avatar_share_for(&subject)
            .await
            .map(|prior| prior.attestation.revision + 1)
            .unwrap_or(0);
        let share = SignedAttestation::new(
            Attestation {
                version: Attestation::CURRENT,
                attester: self.device.public(),
                subject,
                claim: Claim::Avatar {
                    hash: blob.hash,
                    key,
                },
                revision,
            },
            &self.device,
        );
        self.state.save_blob(&blob.hash, &blob.bytes).await?;
        self.state.save_avatar_share(&subject, &share).await?;
        self.push_avatar().await;
        Ok(revision)
    }

    /// Withdraw an avatar share: it stops being served, and observers'
    /// per-responder learned entries replace it away on their next
    /// freshness pull — exactly the `unvouch` semantics.
    pub async fn unshare_avatar(&self, subject: PublicKey) {
        self.state.remove_avatar_share(&subject).await;
    }

    /// Whether this device currently shares a photo of a key (drives the
    /// share toggle, like `vouches` drives the vouch).
    pub async fn shares_avatar(&self, subject: &PublicKey) -> bool {
        self.state.avatar_share_for(subject).await.is_some()
    }

    /// A friend's shared photo of a subject (S5) — "as Bob tells you":
    /// their verified, un-voided `Avatar` endorsement from the learned
    /// store; ciphertext from the local cache, else fetched from the
    /// friend's resolved relays (they push to their own homes), verified
    /// against the claim (hash + AEAD) and cached. Never enters `avatar`
    /// resolution — my override and the subject's self-claim stay the page
    /// and list faces; this renders only inside the through-friends lens.
    pub async fn shared_avatar(
        &self,
        subject: PublicKey,
        friend: PublicKey,
    ) -> Result<Option<Vec<u8>>, Error> {
        let Some(entry) = self
            .state
            .learned(&subject)
            .await
            .into_iter()
            .find(|entry| entry.responder == friend)
        else {
            return Ok(None);
        };
        let Some((hash, key, _)) = super::contacts::shared_avatar_claim(&entry, subject) else {
            return Ok(None);
        };
        if let Some(bytes) = self.state.load_blob(&hash).await
            && let Ok(plaintext) = open_avatar(&bytes, &hash, &key)
        {
            return Ok(Some(plaintext));
        }
        let relays = self
            .relay_resolution(friend)
            .await
            .map(|resolution| resolution.relays)
            .unwrap_or_default();
        for relay in relays {
            match blobs::fetch_encrypted(
                &self.transport,
                &relay,
                &hash,
                self.config.connect_timeout,
                &self.clock,
            )
            .await
            {
                Ok(bytes) => match open_avatar(&bytes, &hash, &key) {
                    Ok(plaintext) => {
                        self.state.save_blob(&hash, &bytes).await?;
                        return Ok(Some(plaintext));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "shared avatar failed verification; skipping")
                    }
                },
                Err(error) => {
                    tracing::debug!(relay = relay.mailbox, %error, "shared avatar fetch failed")
                }
            }
        }
        Ok(None)
    }

    /// Whether a local avatar override is set for a key (drives the "remove
    /// your photo" affordance).
    pub async fn has_local_avatar(&self, key: &PublicKey) -> bool {
        self.state.local_avatar(key).await.is_some()
    }

    /// The best-believed avatar for a key (D1d): the highest-revision
    /// verified self-issued `Avatar` claim across the stored record and
    /// every learned record; ciphertext from the local cache, else fetched
    /// from the relays of the record that carried the winning claim
    /// (that's where its owner pushes), verified against the claim (hash +
    /// AEAD) and cached. `Ok(None)` for no claim *and* for a claim whose
    /// blob is currently unfetchable — display data is best-effort.
    pub async fn avatar(&self, subject: PublicKey) -> Result<Option<Vec<u8>>, Error> {
        // A local override (U6, my lens) wins over any claim — a photo I
        // chose for them, stored on this device only, never fetched.
        if let Some(bytes) = self.state.local_avatar(&subject).await {
            return Ok(Some(bytes));
        }
        if subject == self.device.public() {
            let Some((hash, key, _)) = self.state.avatar_meta().await else {
                return Ok(None);
            };
            let Some(bytes) = self.state.load_blob(&hash).await else {
                return Ok(None);
            };
            return Ok(Some(open_avatar(&bytes, &hash, &key).map_err(Error::Open)?));
        }
        let mut best: Option<(BlobHash, [u8; 32], u64, Vec<RelayEntry>)> = None;
        let mut consider = |record: &ContactRecord| {
            if let Some((hash, key, revision)) = record.self_avatar_claim()
                && best.as_ref().is_none_or(|(_, _, held, _)| revision > *held)
            {
                best = Some((hash, key, revision, record.relays.clone()));
            }
        };
        for (_, record) in self.state.contacts().await? {
            if record.keys.contains(&subject) {
                consider(&record);
            }
        }
        for learned in self.state.learned(&subject).await {
            consider(&learned.record);
        }
        let Some((hash, key, _, relays)) = best else {
            return Ok(None);
        };
        if let Some(bytes) = self.state.load_blob(&hash).await
            && let Ok(plaintext) = open_avatar(&bytes, &hash, &key)
        {
            return Ok(Some(plaintext));
        }
        for relay in relays {
            match blobs::fetch_encrypted(
                &self.transport,
                &relay,
                &hash,
                self.config.connect_timeout,
                &self.clock,
            )
            .await
            {
                Ok(bytes) => match open_avatar(&bytes, &hash, &key) {
                    Ok(plaintext) => {
                        self.state.save_blob(&hash, &bytes).await?;
                        return Ok(Some(plaintext));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "served avatar failed verification; skipping")
                    }
                },
                Err(error) => {
                    tracing::debug!(relay = relay.mailbox, %error, "avatar fetch failed")
                }
            }
        }
        Ok(None)
    }
}

/// The self-record — key, self-attested name, home relays — or `None`
/// until the profile is complete (both parts). Shared by `my_record` (the
/// QR/paste publishing path) and the sync handler (serving `WhoIs` about
/// our own key, D1a), so the two can't drift. The attestation `revision`
/// is the persisted supersession counter, bumped per rename (D1b).
pub(crate) async fn build_own_record<S: Store>(
    device: &DeviceKey,
    state: &ClientState<S>,
) -> Option<ContactRecord> {
    let name = state.profile_name().await?;
    let relays = state.home_relay_entries().await;
    if relays.is_empty() {
        return None;
    }
    let me = device.public();
    let self_claim = |claim: Claim, revision: u64| {
        SignedAttestation::new(
            Attestation {
                version: Attestation::CURRENT,
                attester: me,
                subject: me,
                claim,
                revision,
            },
            device,
        )
    };
    let mut attestations = vec![self_claim(
        Claim::Name(name),
        state.profile_revision().await,
    )];
    // The device label (S1, profile pages): the qualifier beside the name,
    // its own claim kind so the two supersede independently (SPEC §3.2).
    if let Some((label, revision)) = state.device_label_meta().await {
        attestations.push(self_claim(Claim::DeviceLabel(label), revision));
    }
    // The avatar claim (D1d): hash + key together, under the signature —
    // whoever holds the record can fetch and decrypt; relays cannot.
    if let Some((hash, key, revision)) = state.avatar_meta().await {
        attestations.push(self_claim(Claim::Avatar { hash, key }, revision));
    }
    // The outgoing device vouches (D3b, multi-device.md §4): the record
    // gains exactly this — links live in the record's attestations
    // (SPEC §3.6). `keys` stays this device's own key; observers gather
    // link evidence across the records they hold.
    attestations.extend(state.device_vouches().await);
    // …and the issued repudiations (D4b, web-of-trust.md §5): a lost key's
    // disavowal reaches contacts through any freshness pull on US — the
    // endorsement channel needs a servable record for the *subject*, which
    // an un-recognized key no longer has.
    attestations.extend(state.issued_negatives().await);
    Some(ContactRecord::new(vec![me], attestations, relays))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::client::ClientConfig;
    use crate::client::test_kit::{
        LoopClient, befriend, loop_client, mailbox_only, mailbox_spec, refused_frame,
        registered_frame, test_device,
    };
    use crate::hex;
    use crate::ports::clock::{TestClock, TestWallClock};
    use crate::ports::store::TestStore;
    use crate::ports::transport::{Loopback, TestTransport};

    const T0: u64 = 1_700_000_000_000;

    #[tokio::test]
    async fn register_at__should_report_each_relay_on_its_own() {
        // Given
        let open = DeviceKey::from_seed([71; 32]).public();
        let closed = DeviceKey::from_seed([72; 32]).public();
        let net = TestTransport::new();
        let client = Client::with_transport(
            test_device(),
            TestStore::new(),
            ClientConfig::default(),
            TestClock::new(),
            TestWallClock::new(T0),
            net.clone(),
        )
        .await;
        net.dial.connect(&closed).reply(refused_frame());
        net.dial.connect(&open).reply(registered_frame());
        let relays = [
            mailbox_only(&mailbox_spec(&closed)),
            mailbox_only(&mailbox_spec(&open)),
        ]
        .concat();

        // When
        let outcomes = client.register_at(&relays).await;

        // Then
        assert!(
            matches!(
                &outcomes[..],
                [Err(Error::MailboxRefused(relay)), Ok(())] if *relay == mailbox_spec(&closed)
            ),
            "{outcomes:?}"
        );
        assert!(client.home_relays().await.is_empty());
    }

    #[tokio::test]
    async fn register_at__should_carry_the_wake_url_the_edge_last_set() {
        // Given
        let relay = DeviceKey::from_seed([73; 32]).public();
        let net = TestTransport::new();
        let client = Client::with_transport(
            test_device(),
            TestStore::new(),
            ClientConfig::default(),
            TestClock::new(),
            TestWallClock::new(T0),
            net.clone(),
        )
        .await;
        let before = net.dial.connect(&relay);
        before.reply(registered_frame());
        let after = net.dial.connect(&relay);
        after.reply(registered_frame());
        let relays = mailbox_only(&mailbox_spec(&relay));
        let wake = zink_protocol::WakeUrl::new("https://push.example/fcm/token").unwrap();
        let register =
            |wake| zink_protocol::MailboxRequest::new(zink_protocol::MailboxOp::Register { wake });

        // When: registered before the edge has a wake URL, then after
        client.register_at(&relays).await;
        let changed = client.set_wake_url(Some(wake.clone()));
        let again = client.set_wake_url(Some(wake.clone()));
        client.register_at(&relays).await;

        // Then
        assert!(changed);
        assert!(!again);
        assert_eq!(before.requests(), [register(None).to_bytes()]);
        assert_eq!(after.requests(), [register(Some(wake)).to_bytes()]);
    }

    #[tokio::test]
    async fn set_profile__should_bump_the_name_attestation_revision_on_rename_only() {
        // Given: a valid dial string (any 32-byte key is an endpoint id)
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let relay = format!("{}@203.0.113.1:1", hex::encode(&a.public_key().0));
        let revision = async |client: &LoopClient| {
            client
                .my_record()
                .await
                .expect("record")
                .self_name_claim()
                .expect("claim")
                .1
        };

        // When / Then: first profile starts at 0; a re-save of the same
        // name doesn't bump; a rename supersedes (SPEC §3.2)
        a.set_profile("alice", std::slice::from_ref(&relay))
            .await
            .expect("set");
        assert_eq!(revision(&a).await, 0);
        a.set_profile("alice", std::slice::from_ref(&relay))
            .await
            .expect("re-set");
        assert_eq!(revision(&a).await, 0);
        a.set_profile("alicia", std::slice::from_ref(&relay))
            .await
            .expect("rename");
        assert_eq!(revision(&a).await, 1);
    }

    #[tokio::test]
    async fn set_device_label__should_supersede_independently_of_the_name() {
        // Given
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let relay = format!("{}@203.0.113.1:1", hex::encode(&a.public_key().0));
        a.set_profile("mårten", std::slice::from_ref(&relay))
            .await
            .expect("profile");

        // When: label set, re-set unchanged, relabeled — then a rename
        a.set_device_label("phone").await.expect("set");
        let set = a.my_record().await.expect("record");
        a.set_device_label("phone").await.expect("re-set");
        let re_set = a.my_record().await.expect("record");
        a.set_device_label("laptop").await.expect("relabel");
        a.set_profile("mårten ii", std::slice::from_ref(&relay))
            .await
            .expect("rename");
        let renamed = a.my_record().await.expect("record");

        // Then: the label supersedes on change only, and the rename bumps
        // the name's revision without touching the label's (SPEC §3.2
        // per-claim-kind scopes)
        assert_eq!(set.self_device_label_claim(), Some(("phone", 0)));
        assert_eq!(re_set.self_device_label_claim(), Some(("phone", 0)));
        assert_eq!(renamed.self_device_label_claim(), Some(("laptop", 1)));
        assert_eq!(renamed.self_name_claim(), Some(("mårten ii", 1)));
    }

    #[tokio::test]
    async fn set_avatar__should_supersede_and_render_our_own() {
        // Given (avatars first: no profile relays yet, so the push loop has
        // nothing to dial and the test stays offline)
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;

        // When: an avatar is set, then replaced
        let first = a
            .set_avatar(b"first image bytes".to_vec())
            .await
            .expect("set");
        let second = a
            .set_avatar(b"second image bytes".to_vec())
            .await
            .expect("replace");

        // Then: supersession counts up; the published record carries the
        // current claim; our own avatar renders from the local cache
        assert_eq!((first.revision, second.revision), (0, 1));
        let relay = format!("{}@203.0.113.1:1", hex::encode(&a.public_key().0));
        a.set_profile("alice", std::slice::from_ref(&relay))
            .await
            .expect("profile");
        let record = a.my_record().await.expect("record");
        assert_eq!(
            record
                .self_avatar_claim()
                .map(|(hash, _, revision)| (hash, revision)),
            Some((second.hash, 1))
        );
        let rendered = a.avatar(a.public_key()).await.expect("avatar");
        assert_eq!(rendered.as_deref(), Some(b"second image bytes".as_slice()));
    }

    #[tokio::test]
    async fn avatar__should_render_a_contacts_avatar_from_the_verified_cache() {
        // Given: A set an avatar and published a record carrying the claim;
        // B stores that record as a contact and holds the ciphertext in its
        // blob cache — exactly what a successful fetch leaves behind
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let b = loop_client(&wire).await.0;
        let receipt = a.set_avatar(b"portrait".to_vec()).await.expect("set");
        let relay = format!("{}@203.0.113.1:1", hex::encode(&a.public_key().0));
        a.set_profile("alice", std::slice::from_ref(&relay))
            .await
            .expect("profile");
        let ciphertext = a
            .state
            .load_blob(&receipt.hash)
            .await
            .expect("cached at set");
        b.state
            .save_blob(&receipt.hash, &ciphertext)
            .await
            .expect("seed");
        b.add_contact(&a.my_record().await.expect("record"), None)
            .await
            .expect("add");

        // When
        let rendered = b.avatar(a.public_key()).await.expect("avatar");

        // Then: decrypted via the claim's key; at rest it stays ciphertext
        assert_eq!(rendered.as_deref(), Some(b"portrait".as_slice()));
        assert_ne!(
            b.state
                .load_blob(&receipt.hash)
                .await
                .expect("still cached"),
            b"portrait".to_vec(),
            "cache holds ciphertext, like a relay would"
        );
    }

    #[tokio::test]
    async fn share_avatar__should_serve_the_photo_to_friends_who_ask() {
        // Given: bob holds carol with a photo he chose and shares it; bob
        // serves anna (mutual), and anna can dial him
        let wire = Loopback::new();
        let (a, _a_net, _a_clock) = loop_client(&wire).await;
        let (b, _b_net, _b_clock) = loop_client(&wire).await;
        let carol = DeviceKey::from_seed([90; 32]).public();
        let carol_record = ContactRecord::new(
            vec![carol],
            vec![],
            vec![RelayEntry {
                mailbox: "cc@203.0.113.9:9".to_string(),
                relay_url: Some("http://203.0.113.9:9".to_string()),
            }],
        );
        b.add_contact(&carol_record, Some("carol".to_string()))
            .await
            .expect("bob adds carol");
        b.set_local_avatar(carol, b"a picture of carol".to_vec())
            .await
            .expect("photo");
        b.share_avatar(carol).await.expect("share");
        befriend(&b.state, a.public_key()).await;
        a.add_contact(
            &ContactRecord::new(
                vec![b.public_key()],
                vec![],
                vec![RelayEntry {
                    mailbox: "bb@203.0.113.2:2".to_string(),
                    relay_url: Some("http://203.0.113.2:2".to_string()),
                }],
            ),
            Some("bob".to_string()),
        )
        .await
        .expect("anna adds bob");

        // When: anna asks about carol, and the ciphertext reaches her cache
        // (what a successful relay fetch leaves behind)
        a.who_is(carol).await.expect("who_is");
        let share = b
            .state
            .avatar_share_for(&carol)
            .await
            .expect("share stored");
        let Claim::Avatar { hash, .. } = share.attestation.claim else {
            panic!("expected an avatar claim");
        };
        let ciphertext = b.state.load_blob(&hash).await.expect("sealed at share");
        a.state
            .save_blob(&hash, &ciphertext)
            .await
            .expect("seed cache");

        // Then: the friends lens carries the share, and the photo renders
        // as bob tells it — while carol's own face stays unclaimed: a
        // friend's photo never enters `avatar` resolution
        let views = a.friend_views(carol).await.expect("views");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].petname, "bob");
        assert_eq!(views[0].responder, b.public_key());
        assert!(views[0].shares_avatar);
        let photo = a.shared_avatar(carol, b.public_key()).await.expect("fetch");
        assert_eq!(photo.as_deref(), Some(b"a picture of carol".as_slice()));
        assert_eq!(a.avatar(carol).await.expect("avatar"), None);
    }

    #[tokio::test]
    async fn share_avatar__should_reshare_on_a_new_photo_and_die_with_repudiation() {
        // Given: a shared photo of carol
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let carol = DeviceKey::from_seed([91; 32]).public();
        a.add_contact(
            &ContactRecord::new(
                vec![carol],
                vec![],
                vec![RelayEntry {
                    mailbox: "cc@203.0.113.9:9".to_string(),
                    relay_url: None,
                }],
            ),
            Some("carol".to_string()),
        )
        .await
        .expect("add carol");
        a.set_local_avatar(carol, b"first photo".to_vec())
            .await
            .expect("photo");
        let first = a.share_avatar(carol).await.expect("share");

        // When: the photo changes — the standing share follows it
        a.set_local_avatar(carol, b"second photo".to_vec())
            .await
            .expect("new photo");

        // Then: re-shared at the next revision, so what friends fetch is
        // what the toggle says it is
        let reshared = a
            .state
            .avatar_share_for(&carol)
            .await
            .expect("still shared");
        assert_eq!((first, reshared.attestation.revision), (0, 1));

        // When: carol's key is repudiated
        a.repudiate(carol).await.expect("repudiate");

        // Then: the share is withdrawn, and the Negative out-revisions it —
        // copies already learned void under the §4 rule
        assert!(a.state.avatar_share_for(&carol).await.is_none());
        let negative = a.state.vouch_for(&carol).await.expect("negative stored");
        assert!(matches!(negative.attestation.claim, Claim::Negative));
        assert!(negative.attestation.revision > 1);
    }

    #[tokio::test]
    async fn clear_local_avatar__should_withdraw_the_share() {
        // Given: a shared photo
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let carol = DeviceKey::from_seed([92; 32]).public();
        a.add_contact(
            &ContactRecord::new(
                vec![carol],
                vec![],
                vec![RelayEntry {
                    mailbox: "cc@203.0.113.9:9".to_string(),
                    relay_url: None,
                }],
            ),
            Some("carol".to_string()),
        )
        .await
        .expect("add carol");
        a.set_local_avatar(carol, b"photo".to_vec())
            .await
            .expect("photo");
        a.share_avatar(carol).await.expect("share");

        // When: the photo is removed
        a.clear_local_avatar(carol).await;

        // Then: a photo no longer held cannot honestly stay shared
        assert!(a.state.avatar_share_for(&carol).await.is_none());
    }

    #[test]
    fn shared_avatar_claim__should_void_under_a_higher_negative() {
        // Given: one learned entry whose endorsements carry the friend's
        // avatar claim — alone, then beside a higher-revision Negative
        // (the hostile/stale combo an honest client never serves)
        let friend = DeviceKey::from_seed([93; 32]);
        let subject = DeviceKey::from_seed([94; 32]).public();
        let signed = |claim: Claim, revision: u64| {
            SignedAttestation::new(
                Attestation {
                    version: Attestation::CURRENT,
                    attester: friend.public(),
                    subject,
                    claim,
                    revision,
                },
                &friend,
            )
        };
        let avatar = signed(
            Claim::Avatar {
                hash: zink_protocol::BlobHash([7; 32]),
                key: [8; 32],
            },
            1,
        );
        let entry = |endorsements: Vec<SignedAttestation>| crate::state::LearnedRecord {
            responder: friend.public(),
            record: ContactRecord::new(vec![subject], vec![], vec![]),
            endorsements,
            received_ms: 0,
        };

        // When / Then: alive alone; a higher Negative voids it; a lower
        // one does not (the re-share won)
        let alive = entry(vec![avatar.clone()]);
        assert!(crate::client::contacts::shared_avatar_claim(&alive, subject).is_some());
        let voided = entry(vec![avatar.clone(), signed(Claim::Negative, 2)]);
        assert!(crate::client::contacts::shared_avatar_claim(&voided, subject).is_none());
        let outlived = entry(vec![avatar, signed(Claim::Negative, 0)]);
        assert!(crate::client::contacts::shared_avatar_claim(&outlived, subject).is_some());
    }
}
