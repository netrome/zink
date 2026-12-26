//! Person entries (project 7 S2): the observer's local lens over key
//! clusters — a label spanning one or more contact entries, which is what
//! "write a message to Alice" resolves. Purely client-side belief: entries
//! never travel, never enter the protocol, and reference the per-device
//! contact entries underneath (multi-device.md §7's display-vs-addressing
//! separation, cashed in). **Every contact entry belongs to a person** —
//! the eager invariant: adding a contact creates its person row (label
//! initialized from the petname; independent facts thereafter; neither is
//! unique — acts take a [`PersonId`] or an entry's device key), record
//! updates re-point the member stem, and `persons()` self-heals an
//! unclaimed entry on sight (the crash-gap net — normally a no-op).

use std::collections::BTreeSet;
use std::fmt;

use zink_protocol::{Claim, ContactRecord, PublicKey};

use crate::error::Error;
use crate::hex;
use crate::ports::clock::{Clock, WallClock};
use crate::ports::rng::{Draw, Mint};
use crate::ports::store::Store;
use crate::ports::transport::Transport;

use super::Client;
use super::contacts::Contact;

/// The opaque local person id — what every act and page fetch keys on.
/// **Ids identify; labels display and address**: a label is my mutable
/// lens, so nothing holds a reference by it (labels resolve exactly once,
/// at the human boundary — `person_by_label`). An id is an arbitrary
/// local token: a 128-bit uniqueness draw through the rng port's `Mint`
/// capability (scriptable, unlike crypto randomness — distinctness is the
/// whole contract), never derived from keys or content (clusters merge,
/// split, and rename), and never on the wire. The string form is
/// `person:<32 hex>` — typed, so an id in CLI output or a log never reads
/// as just another hex blob (keys, message ids and blob hashes all are),
/// and parsing rejects everything else, stray bare hex included. It
/// round-trips the app's DTO boundary unread. Storage filenames take the
/// raw `u128` instead: bare `{:032x}` — prefix-free and fs-safe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PersonId(u128);

/// The display/parse scheme tag. Deliberately not the wire-artifact style
/// (`ZINK:`… is for things that travel); person ids never do.
const PERSON_ID_PREFIX: &str = "person:";

impl PersonId {
    /// Mint a fresh id — creation sites only (add, split, repair).
    pub(crate) fn mint(rng: &impl Mint) -> Self {
        Self(rng.token128())
    }

    /// The raw id the storage layer files under.
    pub(crate) fn to_storage(self) -> u128 {
        self.0
    }

    /// Rehydrate from the storage form — read paths only.
    pub(crate) fn from_storage(raw: u128) -> Self {
        Self(raw)
    }
}

impl fmt::Display for PersonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PERSON_ID_PREFIX}{:032x}", self.0)
    }
}

impl std::str::FromStr for PersonId {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self, Error> {
        raw.strip_prefix(PERSON_ID_PREFIX)
            .filter(|hex| hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u128::from_str_radix(hex, 16).ok())
            .map(Self)
            .ok_or_else(|| Error::InvalidInput(format!("not a person id: {raw:?}")))
    }
}

/// One person as this client currently believes it: the id, the addressing
/// label, and the member contact entries (the per-device layer — each with
/// its own petname, record, and relays).
#[derive(Clone, Debug)]
pub struct PersonEntry {
    pub id: PersonId,
    pub label: String,
    pub members: Vec<(String, ContactRecord)>,
}

impl PersonEntry {
    /// Every key any member's record lists — the cluster, as evidence.
    pub fn keys(&self) -> BTreeSet<PublicKey> {
        self.members
            .iter()
            .flat_map(|(_, record)| record.keys.iter().copied())
            .collect()
    }

    fn member_stems(&self) -> Vec<PublicKey> {
        self.members
            .iter()
            .filter_map(|(_, record)| record.keys.first().copied())
            .collect()
    }
}

/// Whether two names read as the same one.
fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub(super) fn not_an_entry(key: &PublicKey) -> Error {
    Error::NotAContact(format!("no contact entry for key {}", short(key)))
}

fn short(key: &PublicKey) -> String {
    hex::encode(&key.0[..4])
}

/// How to name keys on screen: one snapshot of the persons, so a view
/// names everyone from the same state. **Display only** — nothing
/// resolves back from what this returns.
///
/// Names are not unique, so where two persons' labels read the same, each
/// is shown with a part of its key: the one thing an impostor cannot copy.
#[derive(Default)]
pub struct Names {
    persons: Vec<PersonEntry>,
}

impl Names {
    pub fn persons(&self) -> &[PersonEntry] {
        &self.persons
    }

    /// The person holding a key.
    pub fn person(&self, key: &PublicKey) -> Option<&PersonEntry> {
        self.persons
            .iter()
            .find(|person| person.members.iter().any(|(_, r)| r.keys.contains(key)))
    }

    /// The persons a name already belongs to.
    pub fn named(&self, name: &str) -> impl Iterator<Item = &PersonEntry> {
        self.persons
            .iter()
            .filter(move |person| same_name(&person.label, name))
    }

    /// What tells this person from the others of the same name: the
    /// device label its first member claims, if any, and its short key.
    /// `None` while the name is theirs alone.
    pub fn hint(&self, person: &PersonEntry) -> Option<String> {
        if self.named(&person.label).all(|other| other.id == person.id) {
            return None;
        }
        let (_, record) = person.members.first()?;
        let key = short(record.keys.first()?);
        Some(match record.self_device_label() {
            Some(device) => format!("{device} · {key}"),
            None => key,
        })
    }

    /// A person's label, with the hint when it needs one.
    pub fn display(&self, person: &PersonEntry) -> String {
        match self.hint(person) {
            Some(hint) => format!("{} ({hint})", person.label),
            None => person.label.clone(),
        }
    }

    /// `display` of the person holding a key; `None` for a key nobody
    /// here holds.
    pub fn of(&self, key: &PublicKey) -> Option<String> {
        self.person(key).map(|person| self.display(person))
    }
}

impl<C: Clock, W: WallClock, N: Transport, R: Draw + Mint, S: Store> Client<C, W, N, R, S> {
    /// A snapshot for naming keys on screen.
    pub async fn names(&self) -> Result<Names, Error> {
        Ok(Names {
            persons: self.persons().await?,
        })
    }

    /// Every person this client believes in, label-sorted. Self-healing:
    /// persisted members whose contact entry is gone drop out (an emptied
    /// person hides), a stem two rows claim (a crash inside a merge)
    /// renders under the first row only, and a contact entry no person
    /// claims — a crash gap, or a store from before the eager invariant —
    /// gets its row minted on sight, so every entry renders exactly once.
    pub async fn persons(&self) -> Result<Vec<PersonEntry>, Error> {
        let contacts = self.state.contacts().await?;
        let entry_for = |stem: &PublicKey| {
            contacts
                .iter()
                .find(|(_, record)| record.keys.first() == Some(stem))
        };
        let mut persons = Vec::new();
        let mut claimed: BTreeSet<PublicKey> = BTreeSet::new();
        for (id, label, member_stems) in self.state.persons().await {
            let members: Vec<(String, ContactRecord)> = member_stems
                .iter()
                .filter(|stem| !claimed.contains(stem))
                .filter_map(entry_for)
                .cloned()
                .collect();
            claimed.extend(members.iter().filter_map(|(_, r)| r.keys.first().copied()));
            if !members.is_empty() {
                persons.push(PersonEntry {
                    id: PersonId(id),
                    label,
                    members,
                });
            }
        }
        for (petname, record) in &contacts {
            let Some(&stem) = record.keys.first() else {
                continue;
            };
            if claimed.contains(&stem) {
                continue;
            }
            let id = self.claim_entry(petname, stem).await?;
            persons.push(PersonEntry {
                id,
                label: petname.clone(),
                members: vec![(petname.clone(), record.clone())],
            });
        }
        persons.sort_by(|a, b| a.label.cmp(&b.label));
        Ok(persons)
    }

    /// Mint and persist the person row claiming one contact entry — the
    /// add-time companion of `save_contact`, and what `persons()` runs on
    /// an unclaimed entry. The label starts as the petname; they are
    /// independent facts from here on (rename_person moves one, the
    /// contact-store rename the other).
    pub(super) async fn claim_entry(
        &self,
        petname: &str,
        stem: PublicKey,
    ) -> Result<PersonId, Error> {
        let id = PersonId::mint(&self.rng);
        self.state
            .save_person(id.to_storage(), petname, &[stem])
            .await?;
        Ok(id)
    }

    /// A person's send-ready recipients: one `Contact` per member entry, so
    /// every key rides **its own entry's** relays — relays bind to the
    /// publishing device, SPEC §3.6.
    pub async fn resolve_person(&self, id: PersonId) -> Result<Vec<Contact>, Error> {
        let person = self.person_by_id(id).await?;
        let mut contacts = Vec::with_capacity(person.members.len());
        for (_, record) in &person.members {
            contacts.push(self.contact_from(record).await);
        }
        Ok(contacts)
    }

    /// Resolve a typed name to send-ready recipients (the CLI's
    /// send-by-name): the person layer first, falling back to the
    /// per-device layer (an entry petname addresses that device alone —
    /// the manual override for "message Alice's phone"). A name several
    /// fit is an error, never a guess.
    pub async fn resolve_named(&self, name: &str) -> Result<Vec<Contact>, Error> {
        match self.person_by_label(name).await {
            Ok(person) => self.resolve_person(person.id).await,
            Err(Error::NotAContact(_)) => self
                .resolve_contact(name)
                .await
                .map(|contact| vec![contact]),
            Err(error) => Err(error),
        }
    }

    /// Merge one person into another — the explicit clustering act (the
    /// evidence popup's accept, or a manual merge). `into` keeps its label
    /// and id; `from` dissolves. Advisory evidence never merges anything:
    /// this act is the only path.
    pub async fn merge_persons(
        &self,
        into: PersonId,
        from: PersonId,
    ) -> Result<PersonEntry, Error> {
        if into == from {
            return Err(Error::InvalidInput(
                "cannot merge a person into itself".into(),
            ));
        }
        let keep = self.person_by_id(into).await?;
        let absorb = self.person_by_id(from).await?;
        let mut members = keep.member_stems();
        members.extend(absorb.member_stems());
        // Grow first, remove after: a crash in between double-claims the
        // stems, which `persons()` renders once (first row wins) until the
        // next act rewrites — never a lost entry.
        self.state
            .save_person(into.to_storage(), &keep.label, &members)
            .await?;
        self.state.remove_person(from.to_storage()).await;
        self.person_by_id(into).await
    }

    /// Split a member entry back out to its own person, labeled by its
    /// petname — the undo of a merge (or of a wrong accept). `member` is
    /// the entry's device key. The source person keeps its label and the
    /// rest of its members.
    pub async fn split_person(&self, member: PublicKey) -> Result<PersonEntry, Error> {
        let source = self
            .persons()
            .await?
            .into_iter()
            .find(|person| person.member_stems().contains(&member))
            .ok_or_else(|| not_an_entry(&member))?;
        if source.members.len() == 1 {
            return Err(Error::InvalidInput(
                "already its own person — nothing to split".into(),
            ));
        }
        let petname = source
            .members
            .iter()
            .find(|(_, record)| record.keys.first() == Some(&member))
            .map(|(petname, _)| petname.clone())
            .ok_or_else(|| not_an_entry(&member))?;
        let mut kept = source.member_stems();
        kept.retain(|stem| *stem != member);
        // Shrink first, split after: a crash in between leaves the member
        // unclaimed, and the `persons()` self-heal re-mints it as its own
        // singleton — the very outcome this act wanted.
        self.state
            .save_person(source.id.to_storage(), &source.label, &kept)
            .await?;
        let split = self.claim_entry(&petname, member).await?;
        self.person_by_id(split).await
    }

    /// Delete a person: every member entry, and what this device made of
    /// them — relay overrides, my photo and its share, my name vouch,
    /// pending offers and label conflicts. Local only: nothing is
    /// published, and sibling devices keep their own entries. Conversations
    /// stay, and so does what others told us about the keys.
    ///
    /// Not a block, and not a stance: their messages still arrive, by the
    /// rules for people we don't know. A standing `Negative` survives —
    /// it is a published warning, not part of the contact.
    pub async fn delete_person(&self, id: PersonId) -> Result<(), Error> {
        let person = self.person_by_id(id).await?;
        // Annotations first, the row last: a crash in between leaves a
        // person that still renders and can be deleted again.
        for key in &person.keys() {
            self.clear_local_avatar(*key).await;
            if let Some(stance) = self.state.vouch_for(key).await
                && !matches!(stance.attestation.claim, Claim::Negative)
            {
                self.state.remove_vouch(key).await;
            }
            self.state.remove_offer(key).await;
        }
        self.state.remove_conflict(id.to_storage()).await;
        for stem in &person.member_stems() {
            self.state.remove_contact(stem).await?;
        }
        self.state.remove_person(id.to_storage()).await;
        Ok(())
    }

    /// Rename a person — the display label, my lens (like a petname,
    /// scoped to the cluster). Any non-empty name will do, one someone
    /// else has included: names are not unique.
    pub async fn rename_person(&self, id: PersonId, new: &str) -> Result<(), Error> {
        let new = new.trim();
        let person = self.person_by_id(id).await?;
        if new == person.label {
            return Ok(());
        }
        self.set_person_label(&person, new).await?;
        // My act supersedes (lens-sync.md §5): a surfaced conflict for
        // this person clears, and the rename travels to the siblings.
        self.state.remove_conflict(id.to_storage()).await;
        self.emit_lens_op(super::lens::LensOp::LabelPerson {
            members: person.keys().iter().map(|key| key.0).collect(),
            label: new.to_string(),
        })
        .await;
        Ok(())
    }

    /// Validation + store write, shared by the manual act above (which
    /// emits) and the adoption replay (which must not — re-emitting an
    /// adopted op would amplify; the original reaches every sibling by
    /// itself).
    pub(super) async fn set_person_label(
        &self,
        person: &PersonEntry,
        new: &str,
    ) -> Result<(), Error> {
        let new = new.trim();
        if new.is_empty() {
            return Err(Error::InvalidInput("person label cannot be empty".into()));
        }
        self.state
            .save_person(person.id.to_storage(), new, &person.member_stems())
            .await
    }

    /// Look a person up by id — the reference every act takes. Total over
    /// everything `persons()` renders: ids are stable for a person's whole
    /// lifetime (only a split's new person, or a merge's dissolved one,
    /// changes the id set).
    pub async fn person_by_id(&self, id: PersonId) -> Result<PersonEntry, Error> {
        self.persons()
            .await?
            .into_iter()
            .find(|person| person.id == id)
            .ok_or_else(|| Error::NotAContact(format!("no person with id {id}")))
    }

    /// Resolve a label to a person — the human boundary (a CLI argument,
    /// send-by-name), and the only place labels resolve. Labels are not
    /// unique: one that several persons carry is an error listing their
    /// ids, never first-match-wins.
    pub async fn person_by_label(&self, label: &str) -> Result<PersonEntry, Error> {
        let mut matching = self.persons().await?;
        matching.retain(|person| person.label == label);
        match matching.len() {
            0 => Err(Error::NotAContact(format!("no person labeled {label:?}"))),
            1 => Ok(matching.remove(0)),
            _ => Err(Error::AmbiguousName {
                name: label.to_string(),
                choices: matching
                    .iter()
                    .map(|person| person.id.to_string())
                    .collect(),
            }),
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use crate::ports::transport::Loopback;
    use zink_protocol::{Claim, DeviceKey, PublicKey, RelayEntry};

    use super::super::Client;
    use super::super::test_kit::{LoopClient, crash_states, loop_client, signed_record};
    use super::PersonId;
    use crate::error::Error;
    use crate::hex;

    fn device_key(n: u8) -> DeviceKey {
        DeviceKey::from_seed([n; 32])
    }

    fn relay(n: u8) -> Vec<RelayEntry> {
        vec![RelayEntry::from_spec(&format!(
            "{}@203.0.113.{n}:1",
            hex::encode(&device_key(100 + n).public().0)
        ))]
    }

    /// The label→id hop the acts no longer do themselves — tests speak
    /// labels (readable), acts take ids.
    async fn id_of<C, W, N, R, S>(client: &Client<C, W, N, R, S>, label: &str) -> PersonId
    where
        C: crate::ports::clock::Clock,
        W: crate::ports::clock::WallClock,
        N: crate::ports::transport::Transport,
        R: crate::ports::rng::Draw + crate::ports::rng::Mint,
        S: crate::ports::store::Store,
    {
        client
            .person_by_label(label)
            .await
            .expect("person by label")
            .id
    }

    #[test]
    fn person_id__should_mint_distinct_ids_that_roundtrip_the_boundary() {
        // Given: a scripted mint — the seam the Mint port buys
        let mint = crate::ports::rng::TestMint(std::cell::Cell::new(0));

        // When
        let a = PersonId::mint(&mint);
        let b = PersonId::mint(&mint);

        // Then: distinct; the typed `person:<32 hex>` form parses back to
        // itself; anything else — bare hex included — refuses at the
        // boundary
        assert_ne!(a, b);
        let shown = a.to_string();
        assert!(shown.starts_with("person:"), "typed, not bare hex: {shown}");
        assert_eq!(shown.len(), "person:".len() + 32);
        assert_eq!(shown.parse::<PersonId>().expect("roundtrip"), a);
        assert!(
            shown
                .trim_start_matches("person:")
                .parse::<PersonId>()
                .is_err()
        );
        assert!("not-an-id".parse::<PersonId>().is_err());
        assert!("p1".parse::<PersonId>().is_err());
    }

    #[tokio::test]
    async fn add_contact__should_create_one_person_per_entry() {
        // Given / When: two ordinary contact adds — the eager invariant
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.add_contact(
            &signed_record(&device_key(1), "alice-phone", 0, relay(1)),
            None,
        )
        .await
        .expect("add");
        a.add_contact(&signed_record(&device_key(2), "bob", 0, relay(2)), None)
            .await
            .expect("add");

        // Then: one persisted person row per entry, labeled by its petname
        assert_eq!(
            a.state.persons().await.len(),
            2,
            "rows persisted at add time"
        );
        let labels: Vec<(String, usize)> = a
            .persons()
            .await
            .expect("persons")
            .iter()
            .map(|person| (person.label.clone(), person.members.len()))
            .collect();
        assert_eq!(
            labels,
            vec![("alice-phone".to_string(), 1), ("bob".to_string(), 1)]
        );
    }

    #[tokio::test]
    async fn persons__should_claim_an_entry_that_bypassed_the_add_act() {
        // Given: an entry written below the add act (a crash gap, or a
        // store from before the eager invariant) — no person row
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.state
            .save_contact(
                "carol",
                &signed_record(&device_key(3), "carol", 0, relay(3)),
            )
            .await
            .expect("save");
        assert_eq!(a.state.persons().await.len(), 0);

        // When: any read runs
        let persons = a.persons().await.expect("persons");

        // Then: the invariant self-healed — claimed, rendered, persisted
        assert_eq!(persons.len(), 1);
        assert_eq!(persons[0].label, "carol");
        assert_eq!(a.state.persons().await.len(), 1);
    }

    #[tokio::test]
    async fn merge_persons__should_cluster_and_resolve_per_entry_relays() {
        // Given: Alice's two devices as two contact entries with distinct
        // relay sets
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let (phone, laptop) = (device_key(1), device_key(2));
        a.add_contact(&signed_record(&phone, "Alice", 0, relay(1)), None)
            .await
            .expect("add phone");
        a.add_contact(&signed_record(&laptop, "alice-laptop", 0, relay(2)), None)
            .await
            .expect("add laptop");

        // When: the explicit clustering act
        let merged = a
            .merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");

        // Then: one person, two member entries; addressing the person
        // reaches both keys, each riding its own entry's relays (relays
        // bind to the publishing device — SPEC §3.6)
        assert_eq!(merged.members.len(), 2);
        assert_eq!(a.persons().await.expect("persons").len(), 1);
        let contacts = a.resolve_named("Alice").await.expect("resolve");
        assert_eq!(contacts.len(), 2);
        assert_eq!(contacts[0].keys, vec![phone.public()]);
        assert_eq!(contacts[1].keys, vec![laptop.public()]);
        assert_ne!(contacts[0].relays, contacts[1].relays);
        // The per-device layer stays addressable underneath
        let device_only = a.resolve_named("alice-laptop").await.expect("member");
        assert_eq!(device_only.len(), 1);
        assert_eq!(device_only[0].keys, vec![laptop.public()]);
    }

    #[tokio::test]
    async fn stage_send__to_a_merged_person_should_reach_both_keys() {
        // Given: a merged two-device person
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let (phone, laptop) = (device_key(1), device_key(2));
        a.add_contact(&signed_record(&phone, "Alice", 0, relay(1)), None)
            .await
            .expect("add");
        a.add_contact(&signed_record(&laptop, "alice-laptop", 0, relay(2)), None)
            .await
            .expect("add");
        a.merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");

        // When: a send addressed by the person label (staged — local only)
        let contacts = a.resolve_named("Alice").await.expect("resolve");
        let staged = a
            .stage_send(&contacts, b"hi alice".to_vec(), vec![])
            .await
            .expect("stage");

        // Then: both device keys are sealed recipients
        let envelopes = a
            .state
            .load_envelopes(staged.conversation)
            .await
            .expect("stored");
        let recipients = &envelopes
            .first()
            .expect("the staged message")
            .core
            .recipients;
        assert!(recipients.contains(&phone.public()));
        assert!(recipients.contains(&laptop.public()));
    }

    #[tokio::test]
    async fn split_person__should_return_a_member_to_its_own_person() {
        // Given
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.add_contact(&signed_record(&device_key(1), "Alice", 0, relay(1)), None)
            .await
            .expect("add");
        a.add_contact(
            &signed_record(&device_key(2), "alice-laptop", 0, relay(2)),
            None,
        )
        .await
        .expect("add");
        a.merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");

        // When
        let split = a.split_person(device_key(2).public()).await.expect("split");

        // Then: two persons again, nothing dangling
        assert_eq!(split.label, "alice-laptop");
        assert_eq!(split.members.len(), 1);
        let persons = a.persons().await.expect("persons");
        assert_eq!(persons.len(), 2);
        assert!(persons.iter().all(|person| !person.members.is_empty()));
    }

    #[tokio::test]
    async fn split_person__should_split_out_a_member_named_like_its_person() {
        // Given: a merged person labeled by one member's petname — the
        // shape merge_persons produces
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.add_contact(&signed_record(&device_key(1), "Alice", 0, relay(1)), None)
            .await
            .expect("add");
        a.add_contact(
            &signed_record(&device_key(2), "alice-laptop", 0, relay(2)),
            None,
        )
        .await
        .expect("add");
        a.merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");

        // When: splitting the namesake member out
        let result = a.split_person(device_key(1).public()).await;

        // Then: two persons called Alice, one device each
        assert_eq!(result.expect("split").label, "Alice");
        let persons = a.persons().await.expect("persons");
        assert_eq!(
            persons
                .iter()
                .map(|person| (person.label.as_str(), person.members.len()))
                .collect::<Vec<_>>(),
            vec![("Alice", 1), ("Alice", 1)]
        );
    }

    #[tokio::test]
    async fn rename_person__should_move_the_label_and_refuse_collisions() {
        // Given
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.add_contact(
            &signed_record(&device_key(1), "alice-phone", 0, relay(1)),
            None,
        )
        .await
        .expect("add");
        a.add_contact(&signed_record(&device_key(2), "bob", 0, relay(2)), None)
            .await
            .expect("add");

        // When: rename by id — the id survives the label move
        let alice = id_of(&a, "alice-phone").await;
        a.rename_person(alice, "Alice").await.expect("rename");

        // Then: resolution follows the new label at the same id; the old
        // label now only reaches the member entry (petname layer)
        assert_eq!(id_of(&a, "Alice").await, alice);
        assert_eq!(a.resolve_named("Alice").await.expect("resolve").len(), 1);
        assert_eq!(
            a.resolve_named("alice-phone").await.expect("member").len(),
            1
        );
    }

    #[tokio::test]
    async fn add_contact__should_free_a_name_its_holder_was_renamed_from() {
        // Given: a stale "Mårten", renamed out of the way
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.add_contact(&signed_record(&device_key(1), "Mårten", 0, relay(1)), None)
            .await
            .expect("add stale");
        a.rename_person(id_of(&a, "Mårten").await, "Mårten old")
            .await
            .expect("rename");

        // When
        a.add_contact(&signed_record(&device_key(2), "Mårten", 0, relay(2)), None)
            .await
            .expect("add new");

        // Then: the name reaches the new device alone
        let contacts = a.resolve_named("Mårten").await.expect("resolve");
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].keys, vec![device_key(2).public()]);
    }

    #[tokio::test]
    async fn resolve_named__should_refuse_a_label_two_persons_carry() {
        // Given
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        for n in [1, 2] {
            a.add_contact(&signed_record(&device_key(n), "Alice", 0, relay(n)), None)
                .await
                .expect("add");
        }

        // When
        let result = a.resolve_named("Alice").await;

        // Then: refused with ids that each resolve
        let Err(Error::AmbiguousName { choices, .. }) = result else {
            panic!("a label two persons carry must not resolve");
        };
        assert_eq!(choices.len(), 2);
        for choice in choices {
            let id = choice.parse().expect("a person id");
            assert_eq!(a.resolve_person(id).await.expect("resolve").len(), 1);
        }
    }

    #[tokio::test]
    async fn names__should_tell_namesakes_apart_by_key_and_leave_others_plain() {
        // Given: two that read as the same name, and bob
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        for (n, name) in [(1, "Alice"), (2, "alice"), (3, "bob")] {
            a.add_contact(&signed_record(&device_key(n), name, 0, relay(n)), None)
                .await
                .expect("add");
        }
        let keys = [1, 2, 3].map(|n| device_key(n).public());
        let short = |key: &PublicKey| hex::encode(&key.0[..4]);

        // When
        let labels = a.participant_labels(&keys).await.expect("labels");

        // Then
        assert_eq!(
            labels,
            vec![
                format!("Alice ({})", short(&keys[0])),
                format!("alice ({})", short(&keys[1])),
                "bob".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn delete_person__should_remove_every_entry_and_what_i_made_of_them() {
        // Given: a two-device alice with an override, a photo, a vouch and
        // an offer; and bob
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let (phone, laptop) = (device_key(1).public(), device_key(2).public());
        let phone_record = signed_record(&device_key(1), "Alice", 0, relay(1));
        a.add_contact(&phone_record, None).await.expect("add");
        a.add_contact(
            &signed_record(&device_key(2), "alice-laptop", 0, relay(2)),
            None,
        )
        .await
        .expect("add");
        a.add_contact(&signed_record(&device_key(3), "bob", 0, relay(3)), None)
            .await
            .expect("add");
        let alice = id_of(&a, "Alice").await;
        a.merge_persons(alice, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");
        a.set_relay_override(phone, &[relay(9)[0].to_spec()])
            .await
            .expect("override");
        a.set_local_avatar(phone, vec![1, 2, 3])
            .await
            .expect("photo");
        a.vouch(laptop).await.expect("vouch");
        a.state
            .save_offer(&phone, &device_key(8).public(), "Alice", &phone_record)
            .await
            .expect("offer");

        // When
        a.delete_person(alice).await.expect("delete");

        // Then
        let left = a.persons().await.expect("persons");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].label, "bob");
        assert_eq!(a.contacts().await.expect("contacts").len(), 1);
        assert!(!a.has_local_avatar(&phone).await);
        assert!(!a.vouches(&laptop).await);
        assert!(a.state.offers().await.is_empty());
        // …and nothing of the old entry reaches one added later
        a.add_contact(&phone_record, None).await.expect("re-add");
        assert_eq!(
            a.relay_status(phone).await.expect("status").source,
            crate::RelaySource::Scanned
        );
    }

    #[tokio::test]
    async fn delete_person__should_keep_a_published_repudiation() {
        // Given
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let mallory = device_key(1).public();
        a.add_contact(&signed_record(&device_key(1), "mallory", 0, relay(1)), None)
            .await
            .expect("add");
        a.repudiate(mallory).await.expect("repudiate");

        // When
        a.delete_person(id_of(&a, "mallory").await)
            .await
            .expect("delete");

        // Then
        let stance = a.state.vouch_for(&mallory).await.expect("still stands");
        assert!(matches!(stance.attestation.claim, Claim::Negative));
        assert_eq!(a.state.issued_negatives().await.len(), 1);
    }

    #[tokio::test]
    async fn delete_person__should_keep_the_conversations() {
        // Given
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        a.add_contact(&signed_record(&device_key(1), "Alice", 0, relay(1)), None)
            .await
            .expect("add");
        let to = a.resolve_named("Alice").await.expect("resolve");
        let staged = a
            .stage_send(&to, b"hi alice".to_vec(), vec![])
            .await
            .expect("stage");

        // When
        a.delete_person(id_of(&a, "Alice").await)
            .await
            .expect("delete");

        // Then: still listed (I wrote in it), its member shown by key
        let conversations = a.conversations().await.expect("conversations");
        let kept = conversations
            .iter()
            .find(|summary| summary.id == staged.conversation)
            .expect("the conversation stays");
        assert!(kept.known);
        let alice = device_key(1).public();
        assert_eq!(
            a.participant_labels(&[alice]).await.expect("labels"),
            vec![hex::encode(&alice.0[..4])]
        );
    }

    #[tokio::test]
    async fn update_contact__should_keep_a_rekeyed_member_clustered() {
        // Given: a merged person whose laptop entry is about to re-key —
        // the fresh record leads with the new key, listing the old one
        // (the multi-device.md §4 re-scan shape)
        let wire = Loopback::new();
        let a = loop_client(&wire).await.0;
        let (phone, laptop, fresh) = (device_key(1), device_key(2), device_key(3));
        a.add_contact(&signed_record(&phone, "Alice", 0, relay(1)), None)
            .await
            .expect("add");
        a.add_contact(&signed_record(&laptop, "alice-laptop", 0, relay(2)), None)
            .await
            .expect("add");
        a.merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");
        let mut rekeyed = signed_record(&fresh, "alice laptop", 1, relay(2));
        rekeyed.keys.push(laptop.public());

        // When: the explicit update act moves the entry's stem
        a.update_contact(&rekeyed).await.expect("update");

        // Then: the membership followed the stem — nothing dangles
        let persons = a.persons().await.expect("persons");
        assert_eq!(persons.len(), 1, "the cluster held: {persons:?}");
        assert_eq!(persons[0].label, "Alice");
        assert_eq!(persons[0].members.len(), 2);
        assert!(persons[0].keys().contains(&fresh.public()));
    }

    // ===== crash ordering (project 9 S3): every write prefix of an act =====

    /// The eager invariant as `persons()` presents it, self-heal included:
    /// every stored contact entry renders in exactly one person.
    async fn assert_each_entry_renders_once(client: &LoopClient, landed: usize) {
        let persons = client.persons().await.expect("persons");
        for (petname, record) in client.state.contacts().await.expect("contacts") {
            let stem = record.keys.first().copied();
            let renders = persons
                .iter()
                .flat_map(|person| &person.members)
                .filter(|(_, member)| member.keys.first().copied() == stem)
                .count();
            assert_eq!(
                renders, 1,
                "after {landed} write(s): {petname} renders {renders}×"
            );
        }
    }

    /// Whether the person labeled `label` holds an entry for any of `keys`.
    async fn clusters(client: &LoopClient, label: &str, keys: &[PublicKey]) -> bool {
        client
            .persons()
            .await
            .expect("persons")
            .iter()
            .any(|person| {
                person.label == label && person.keys().iter().any(|key| keys.contains(key))
            })
    }

    /// Alice's phone and laptop entries, merged under "Alice".
    async fn merged_alice() -> LoopClient {
        let (a, _net, _clock) = loop_client(&crate::ports::transport::Loopback::new()).await;
        a.add_contact(&signed_record(&device_key(1), "Alice", 0, relay(1)), None)
            .await
            .expect("add phone");
        a.add_contact(
            &signed_record(&device_key(2), "alice-laptop", 0, relay(2)),
            None,
        )
        .await
        .expect("add laptop");
        a.merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");
        a
    }

    #[tokio::test]
    async fn add_contact__should_render_the_entry_once_at_every_crash_point() {
        // Given
        let (a, _net, _clock) = loop_client(&crate::ports::transport::Loopback::new()).await;
        let since = a.state.store().writes();

        // When
        a.add_contact(&signed_record(&device_key(1), "alice", 0, relay(1)), None)
            .await
            .expect("add");

        // Then
        for (landed, crashed) in crash_states(&a, since).await {
            assert_each_entry_renders_once(&crashed, landed).await;
        }
    }

    #[tokio::test]
    async fn merge_persons__should_lose_no_entry_at_any_crash_point() {
        // Given
        let (a, _net, _clock) = loop_client(&crate::ports::transport::Loopback::new()).await;
        a.add_contact(&signed_record(&device_key(1), "Alice", 0, relay(1)), None)
            .await
            .expect("add phone");
        a.add_contact(
            &signed_record(&device_key(2), "alice-laptop", 0, relay(2)),
            None,
        )
        .await
        .expect("add laptop");
        let since = a.state.store().writes();

        // When
        a.merge_persons(id_of(&a, "Alice").await, id_of(&a, "alice-laptop").await)
            .await
            .expect("merge");

        // Then
        for (landed, crashed) in crash_states(&a, since).await {
            assert_eq!(crashed.state.contacts().await.expect("contacts").len(), 2);
            assert_each_entry_renders_once(&crashed, landed).await;
        }
    }

    #[tokio::test]
    async fn split_person__should_lose_no_entry_at_any_crash_point() {
        // Given
        let a = merged_alice().await;
        let since = a.state.store().writes();

        // When
        a.split_person(device_key(2).public()).await.expect("split");

        // Then
        for (landed, crashed) in crash_states(&a, since).await {
            assert_eq!(crashed.state.contacts().await.expect("contacts").len(), 2);
            assert_each_entry_renders_once(&crashed, landed).await;
        }
    }

    #[tokio::test]
    async fn update_contact__should_never_lose_a_rekeyed_entry_at_any_crash_point() {
        // Given: the laptop entry about to re-key (multi-device.md §4)
        let a = merged_alice().await;
        let (laptop, fresh) = (device_key(2).public(), device_key(3).public());
        let mut rekeyed = signed_record(&device_key(3), "alice laptop", 1, relay(2));
        rekeyed.keys.push(laptop);
        let since = a.state.store().writes();

        // When
        a.update_contact(&rekeyed).await.expect("update");

        // Then: a duplicate is allowed mid-way, a missing laptop never
        for (landed, crashed) in crash_states(&a, since).await {
            let contacts = crashed.state.contacts().await.expect("contacts");
            assert!(
                contacts.iter().any(|(_, record)| {
                    record.keys.first() == Some(&laptop) || record.keys.first() == Some(&fresh)
                }),
                "after {landed} write(s): the laptop entry is gone"
            );
            assert_each_entry_renders_once(&crashed, landed).await;
        }
    }

    #[tokio::test]
    async fn update_contact__should_keep_a_rekeyed_member_clustered_at_every_crash_point() {
        // Given
        let a = merged_alice().await;
        let (laptop, fresh) = (device_key(2).public(), device_key(3).public());
        let mut rekeyed = signed_record(&device_key(3), "alice laptop", 1, relay(2));
        rekeyed.keys.push(laptop);
        let since = a.state.store().writes();

        // When
        a.update_contact(&rekeyed).await.expect("update");

        // Then: under its old key or its new one, the laptop stays Alice's
        for (landed, crashed) in crash_states(&a, since).await {
            assert!(
                clusters(&crashed, "Alice", &[laptop, fresh]).await,
                "after {landed} write(s): the laptop fell out of Alice's cluster: {:?}",
                crashed
                    .persons()
                    .await
                    .expect("persons")
                    .iter()
                    .map(|person| (person.label.clone(), person.members.len()))
                    .collect::<Vec<_>>()
            );
        }
    }
}
