//! Sync wire protocol (D0): the request/response objects a client exchanges
//! with a *peer* to pull history — `get` / `get-successors` (SPEC §5.2, and
//! `docs/design/sync-primitives.md`). Pure data — transport lives in the
//! client edge. Distinct ALPN from the mailbox: peers speak this to each
//! other, never to a relay.

use borsh::{BorshDeserialize, BorshSerialize};

use crate::Versioned;
use crate::attestation::SignedAttestation;
use crate::codec::{self, DecodeError};
use crate::contact_record::ContactRecord;
use crate::keys::PublicKey;
use crate::message::{KeyWrap, MessageEnvelope, MessageId};

/// ALPN for the peer sync protocol. The generation lives here, so
/// incompatible speakers never exchange frames.
pub const SYNC_ALPN: &[u8] = b"zink-sync/1";

/// One request per bi-stream; caps enforced via `read_to_end` limits. A `Get`
/// returns a single envelope, so the response cap mirrors the mailbox's
/// per-envelope headroom rather than a full-mailbox page. The *request* cap
/// matches the mailbox's (`MAX_REQUEST_BYTES`) because `Deliver` (D5) carries
/// a full envelope in the request direction, exactly like a deposit — the
/// pull ops stay tiny, and the cap a peer exposes to a caller it serves is
/// the same one the relay already exposes to anyone.
pub const MAX_SYNC_REQUEST_BYTES: usize = 1 << 20;
pub const MAX_SYNC_RESPONSE_BYTES: usize = 16 << 20;

/// The `GetKeys` batch bound (D3d): both sides enforce it — the requester
/// chunks, the server answers at most this many ids per request. Sized so
/// a full batch fits `MAX_SYNC_REQUEST_BYTES` with headroom.
pub const MAX_GET_KEYS_IDS: usize = 24;

/// One sync operation, addressed by content id. Served at the peer's
/// discretion (SPEC §5.2): a peer answers what it holds and chooses to share.
#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub struct SyncRequest {
    pub version: u16,
    pub op: SyncOp,
}

impl Versioned for SyncRequest {
    const CURRENT: u16 = 1;
    const ACCEPTED: &'static [u16] = &[1];
}

impl SyncRequest {
    pub fn new(op: SyncOp) -> Self {
        Self {
            version: Self::CURRENT,
            op,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        codec::canonical_bytes(self)
    }

    pub fn try_from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        codec::decode_versioned(bytes)
    }
}

#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub enum SyncOp {
    /// Fetch a message by id (the DAG skeleton + ciphertext; the requester
    /// verifies authorship and content-addressing, and decrypts only what it
    /// holds a key-wrap for).
    Get { id: MessageId },
    /// Ids of held messages whose `parents` include `id` — pull forward.
    GetSuccessors { id: MessageId },
    /// Identity discovery (SPEC §3.5, D1): "who is this key?" Answered with
    /// the responder's stored record for it — or `NotHeld`, at discretion.
    /// (Appended so existing BORSH variant tags stay stable.)
    WhoIs { key: PublicKey },
    /// Re-wrap (SPEC §5.2, D3d): "re-seal these messages' content-keys to
    /// me." Bounded batch (`MAX_GET_KEYS_IDS`); served to recognized own
    /// devices only at D3 — anyone else gets `NotHeld` (multi-device.md
    /// §6). (Appended — tags stable.)
    GetKeys { ids: Vec<MessageId> },
    /// Direct delivery (D5, direct-delivery.md §3): "here is a message for
    /// you." The one **push** on an otherwise pull-only ALPN — a client
    /// accepting an envelope addressed to it, so two reachable peers need no
    /// mailbox at all (SPEC §5.1's "over direct iroh connections", closing
    /// the intent/implementation gap). Answered `Stored` only after a
    /// durable store; anything else means the sender must fall back to the
    /// recipient's mailbox. (Appended — tags stable.)
    Deliver { envelope: Box<MessageEnvelope> },
    /// Presence (presence.md §3): "I am here; believe it for `ttl_secs`."
    /// Volunteered by the caller — the claimant is the connection key, so
    /// nothing is signed or stored — and counted on the receiver's own
    /// clock, so it carries no timestamp. `0` means "gone". Never deposited
    /// in a mailbox. Always answered `Noted`. (Appended — tags stable.)
    Here { ttl_secs: u32 },
}

#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub struct SyncResponse {
    pub version: u16,
    pub result: SyncResult,
}

impl Versioned for SyncResponse {
    const CURRENT: u16 = 1;
    const ACCEPTED: &'static [u16] = &[1];
}

impl SyncResponse {
    pub fn new(result: SyncResult) -> Self {
        Self {
            version: Self::CURRENT,
            result,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        codec::canonical_bytes(self)
    }

    pub fn try_from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        codec::decode_versioned(bytes)
    }
}

#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub enum SyncResult {
    /// `Get` hit. (Boxed for variant-size balance; BORSH encodes `Box<T>` as `T`.)
    Envelope {
        envelope: Box<MessageEnvelope>,
    },
    /// `Get` miss, or the peer declined to serve this id. Also the `WhoIs`
    /// miss: not-knowing and declining are indistinguishable (SPEC §5.2).
    /// And a declined `Deliver` (D5) — a peer may refuse a push for any
    /// reason (not a contact, not addressed to it, unverifiable); the sender
    /// learns only "not stored", and falls back to the mailbox.
    NotHeld,
    /// `GetSuccessors` — known children (possibly empty).
    Successors {
        ids: Vec<MessageId>,
    },
    Error {
        code: SyncErrorCode,
    },
    /// `WhoIs` hit: the responder's stored record — the subject's signed
    /// self-claims relayed verbatim, which the requester verifies like a
    /// scanned QR — plus the responder's **own** signed claims about the
    /// subject (D4a, web-of-trust.md §3: SPEC §3.5's "return their
    /// attestations about that key"). An endorsement counts only when its
    /// attester IS the answering connection key — relaying others' claims
    /// would be second-hand gossip; hop limit 1 stays structural.
    /// (Variant appended at D1a; `endorsements` added in-place at v1,
    /// pre-deployment norm.)
    Known {
        record: Box<ContactRecord>,
        endorsements: Vec<SignedAttestation>,
    },
    /// `GetKeys` — a fresh wrap per re-sealable id. Misses are simply
    /// absent; the requester verifies each wrap (its own key, the body
    /// opens) before appending it. (Appended — tags stable.)
    Wraps {
        wraps: Vec<(MessageId, KeyWrap)>,
    },
    /// `Deliver` accepted **and durably stored** (D5) — the ack the sender
    /// needs before it skips the mailbox deposit for this recipient.
    /// Transport success is not delivery: acking before the store lands
    /// would be a silent delivery hole (direct-delivery.md §3), the exact
    /// failure the outbox exists to prevent. Idempotent: re-delivering a
    /// message already held acks again. (Appended — tags stable.)
    Stored,
    /// The one answer to `Here`, whatever the receiver did with it: the
    /// same for a contact and a stranger, so it says only that the request
    /// arrived. (Appended — tags stable.)
    Noted,
}

#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyncErrorCode {
    /// The request could not be decoded.
    Malformed,
    /// The peer failed internally; retrying is reasonable.
    Internal,
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::keys::DeviceKey;
    use crate::message::{KeyCommitment, MessageCore};

    fn sample_envelope() -> MessageEnvelope {
        let sender = DeviceKey::from_seed([1; 32]);
        let core = MessageCore {
            version: MessageCore::CURRENT,
            conversation: None,
            parents: vec![],
            recipients: vec![DeviceKey::from_seed([2; 32]).public()],
            sender: sender.public(),
            seq: 0,
            logical: 0,
            timestamp_ms: 0,
            body: vec![1, 2, 3],
            key_commit: KeyCommitment([0; 32]),
            blob_refs: vec![],
        };
        MessageEnvelope::new(core, &sender)
    }

    /// A record with every field populated, so the `Known` round-trip
    /// exercises the nested attestation + relay-entry decode.
    fn sample_record() -> ContactRecord {
        use crate::attestation::{Attestation, Claim, SignedAttestation};
        use crate::contact_record::RelayEntry;
        let subject = DeviceKey::from_seed([4; 32]);
        let attestation = SignedAttestation::new(
            Attestation {
                version: Attestation::CURRENT,
                attester: subject.public(),
                subject: subject.public(),
                claim: Claim::Name("Carol".to_string()),
                revision: 1,
            },
            &subject,
        );
        ContactRecord::new(
            vec![subject.public()],
            vec![attestation],
            vec![RelayEntry {
                mailbox: "aa@203.0.113.1:1".to_string(),
                relay_url: Some("http://203.0.113.1:2".to_string()),
            }],
        )
    }

    #[test]
    fn request_roundtrip__should_decode_every_op_to_the_original() {
        // Given
        let ops = [
            SyncOp::Get {
                id: sample_envelope().id(),
            },
            SyncOp::GetSuccessors {
                id: sample_envelope().id(),
            },
            SyncOp::WhoIs {
                key: DeviceKey::from_seed([3; 32]).public(),
            },
            SyncOp::GetKeys {
                ids: vec![sample_envelope().id(), MessageId([7; 32])],
            },
            SyncOp::Deliver {
                envelope: Box::new(sample_envelope()),
            },
            SyncOp::Here { ttl_secs: 75 },
        ];

        for op in ops {
            // When
            let request = SyncRequest::new(op);
            let decoded = SyncRequest::try_from_bytes(&request.to_bytes()).unwrap();

            // Then
            assert_eq!(decoded, request);
        }
    }

    #[test]
    fn response_roundtrip__should_decode_every_result_to_the_original() {
        // Given
        let results = [
            SyncResult::Envelope {
                envelope: Box::new(sample_envelope()),
            },
            SyncResult::NotHeld,
            SyncResult::Successors {
                ids: vec![sample_envelope().id()],
            },
            SyncResult::Error {
                code: SyncErrorCode::Malformed,
            },
            SyncResult::Known {
                record: Box::new(sample_record()),
                endorsements: vec![{
                    use crate::attestation::{Attestation, Claim};
                    let voucher = DeviceKey::from_seed([6; 32]);
                    SignedAttestation::new(
                        Attestation {
                            version: Attestation::CURRENT,
                            attester: voucher.public(),
                            subject: DeviceKey::from_seed([4; 32]).public(),
                            claim: Claim::Name("Carol".to_string()),
                            revision: 2,
                        },
                        &voucher,
                    )
                }],
            },
            SyncResult::Wraps {
                wraps: vec![(
                    sample_envelope().id(),
                    crate::message::KeyWrap {
                        recipient: DeviceKey::from_seed([5; 32]).public(),
                        sealed: vec![crate::message::SealedKey {
                            object: crate::message::SealedRef::Body,
                            sealed_key: vec![9; 48],
                        }],
                    },
                )],
            },
            SyncResult::Stored,
            SyncResult::Noted,
        ];

        for result in results {
            // When
            let response = SyncResponse::new(result);
            let decoded = SyncResponse::try_from_bytes(&response.to_bytes()).unwrap();

            // Then
            assert_eq!(decoded, response);
        }
    }

    #[test]
    fn try_from_bytes__should_reject_an_unsupported_version() {
        // Given
        let mut bytes = SyncRequest::new(SyncOp::Get {
            id: sample_envelope().id(),
        })
        .to_bytes();
        bytes[0..2].copy_from_slice(&9u16.to_le_bytes());

        // When / Then
        assert_eq!(
            SyncRequest::try_from_bytes(&bytes),
            Err(DecodeError::UnsupportedVersion { found: 9 })
        );
    }

    #[test]
    fn try_from_bytes__should_error_on_hostile_input_without_panicking() {
        let valid = SyncRequest::new(SyncOp::Get {
            id: sample_envelope().id(),
        })
        .to_bytes();
        for len in [0, 1, 2, valid.len() - 1] {
            assert!(SyncRequest::try_from_bytes(&valid[..len]).is_err());
        }
        let mut garbage = vec![1u8, 0u8];
        garbage.extend([0xFF; 32]);
        assert!(SyncRequest::try_from_bytes(&garbage).is_err());
        assert!(SyncResponse::try_from_bytes(&garbage).is_err());
    }
}
