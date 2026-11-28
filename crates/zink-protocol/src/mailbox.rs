//! Mailbox wire protocol: the request/response objects a client exchanges
//! with a relay (see `docs/design/mailbox-wire-protocol.md`). Pure data —
//! transport lives in the relay and client edges.

use borsh::{BorshDeserialize, BorshSerialize};

use crate::Versioned;
use crate::codec::{self, DecodeError};
use crate::message::{MessageEnvelope, MessageId};

/// ALPN for the mailbox protocol. The protocol generation lives here, so
/// incompatible speakers never exchange frames.
pub const MAILBOX_ALPN: &[u8] = b"zink-mailbox/1";

/// One request per bi-stream; caps enforced via `read_to_end` limits.
pub const MAX_REQUEST_BYTES: usize = 1 << 20;
pub const MAX_RESPONSE_BYTES: usize = 16 << 20;

/// A `Fetch` response carries at most this many bytes of envelopes, so a
/// large mailbox is drained page-by-page instead of overflowing
/// `MAX_RESPONSE_BYTES` in one unpaginated response (which would wedge the
/// mailbox — the client couldn't read it, so couldn't ack it). Headroom is
/// left under `MAX_RESPONSE_BYTES` for framing; the relay always includes at
/// least one envelope so a full mailbox always makes progress. The client
/// repeats `fetch` (advancing `after`) until a page comes back empty.
pub const MAX_FETCH_PAGE_BYTES: usize = 12 << 20;

/// Upper bound on a [`WakeUrl`]. Generous on purpose: the push token a URL
/// carries has no size its issuer promises, and the relay stores one per
/// mailbox, so the bound only has to keep a hostile `Register` small.
pub const MAX_WAKE_URL_BYTES: usize = 4096;

/// Where a relay may send a content-free wake for a mailbox whose deposits
/// sit undrained (`docs/design/mailbox-wire-protocol.md`). **Opaque here:**
/// the protocol carries a bounded, non-empty string and gives it no
/// structure. Reading it as a URL, and deciding whether to contact it at
/// all, is the relay's edge and the relay operator's policy.
///
/// A bearer capability: whoever holds it can wake the device, so a client
/// hands it only to relays it registers with.
#[derive(BorshSerialize, Clone, PartialEq, Eq)]
pub struct WakeUrl(String);

/// A string that cannot be a [`WakeUrl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeUrlError {
    Empty,
    TooLong,
}

impl std::fmt::Display for WakeUrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "a wake URL cannot be empty"),
            Self::TooLong => write!(f, "a wake URL is at most {MAX_WAKE_URL_BYTES} bytes"),
        }
    }
}

impl std::error::Error for WakeUrlError {}

impl WakeUrl {
    pub fn new(url: impl Into<String>) -> Result<Self, WakeUrlError> {
        let url = url.into();
        if url.is_empty() {
            return Err(WakeUrlError::Empty);
        }
        if url.len() > MAX_WAKE_URL_BYTES {
            return Err(WakeUrlError::TooLong);
        }
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Redacted: the URL embeds a push token, and `Debug` output ends up in logs.
impl std::fmt::Debug for WakeUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WakeUrl({} bytes)", self.0.len())
    }
}

/// Decoding enforces the same bounds as [`WakeUrl::new`], so a value that
/// exists is always valid, whichever way it arrived.
impl BorshDeserialize for WakeUrl {
    fn deserialize_reader<R: borsh::io::Read>(reader: &mut R) -> borsh::io::Result<Self> {
        let url = String::deserialize_reader(reader)?;
        Self::new(url).map_err(|e| borsh::io::Error::new(borsh::io::ErrorKind::InvalidData, e))
    }
}

/// One mailbox operation. `register`/`fetch`/`ack` act on the mailbox of the
/// key that authenticated the connection — no other mailbox can be named.
#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub struct MailboxRequest {
    pub version: u16,
    pub op: MailboxOp,
}

/// Version 2 gave `Register` its wake URL. Version 1 is not accepted: a
/// unit `Register` and a `Register { wake }` share a variant index, so the
/// two shapes cannot be told apart inside one decoder.
impl Versioned for MailboxRequest {
    const CURRENT: u16 = 2;
    const ACCEPTED: &'static [u16] = &[2];
}

impl MailboxRequest {
    pub fn new(op: MailboxOp) -> Self {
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
pub enum MailboxOp {
    /// Create or refresh the caller's mailbox, and replace its wake URL:
    /// `None` clears a stored one, so the latest `Register` always wins.
    Register { wake: Option<WakeUrl> },
    /// Store an envelope for its recipients' mailboxes on this relay.
    /// (Boxed for variant-size balance; BORSH encodes `Box<T>` exactly as `T`.)
    Deposit { envelope: Box<MessageEnvelope> },
    /// Return envelopes deposited after `after` (0 = from the beginning).
    Fetch { after: u64 },
    /// Drop delivered envelopes with cursor ≤ `up_to`.
    Ack { up_to: u64 },
}

#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub struct MailboxResponse {
    pub version: u16,
    pub result: MailboxResult,
}

/// Version 2 gave `Registered` its `wake_accepted` answer.
impl Versioned for MailboxResponse {
    const CURRENT: u16 = 2;
    const ACCEPTED: &'static [u16] = &[2];
}

impl MailboxResponse {
    pub fn new(result: MailboxResult) -> Self {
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
pub enum MailboxResult {
    /// The mailbox exists. `wake_accepted` is true only when the request
    /// carried a wake URL **and** this relay will use it. A relay that will
    /// not contact that URL (operator policy) still hosts the mailbox, and
    /// says so here instead of leaving the device waiting on wakes that
    /// will never be sent.
    Registered {
        wake_accepted: bool,
    },
    /// Idempotency receipt: returned whether or not the deposit was new.
    Deposited {
        id: MessageId,
    },
    Envelopes {
        items: Vec<MailboxItem>,
    },
    Acked,
    Error {
        code: MailboxErrorCode,
    },
}

/// A fetched envelope with its relay-local cursor, so the client can ack
/// precisely. Real ordering is the DAG — the cursor is only a drain marker.
#[derive(BorshSerialize, BorshDeserialize, Clone, PartialEq, Eq, Debug)]
pub struct MailboxItem {
    pub cursor: u64,
    pub envelope: MessageEnvelope,
}

#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MailboxErrorCode {
    /// The request could not be decoded.
    Malformed,
    /// The relay failed internally; retrying is reasonable.
    Internal,
    /// This relay declines to host a mailbox for the calling key — operator
    /// policy (SPEC §5.3: *who may deposit* and retention are the operator's
    /// call, not the protocol's). Retrying does not help; use another relay.
    /// Answered honestly rather than acknowledging a registration the relay
    /// will not honour — a false `Registered` would silently black-hole the
    /// caller's mail.
    Refused,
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

    #[test]
    fn request_roundtrip__should_decode_every_op_to_the_original() {
        // Given
        let ops = [
            MailboxOp::Register { wake: None },
            MailboxOp::Register {
                wake: Some(WakeUrl::new("https://push.example/fcm/token").unwrap()),
            },
            MailboxOp::Deposit {
                envelope: Box::new(sample_envelope()),
            },
            MailboxOp::Fetch { after: 7 },
            MailboxOp::Ack { up_to: 9 },
        ];

        for op in ops {
            // When
            let request = MailboxRequest::new(op);
            let decoded = MailboxRequest::try_from_bytes(&request.to_bytes()).unwrap();

            // Then
            assert_eq!(decoded, request);
        }
    }

    #[test]
    fn response_roundtrip__should_decode_every_result_to_the_original() {
        // Given
        let results = [
            MailboxResult::Registered {
                wake_accepted: false,
            },
            MailboxResult::Registered {
                wake_accepted: true,
            },
            MailboxResult::Deposited {
                id: sample_envelope().id(),
            },
            MailboxResult::Envelopes {
                items: vec![MailboxItem {
                    cursor: 3,
                    envelope: sample_envelope(),
                }],
            },
            MailboxResult::Acked,
            MailboxResult::Error {
                code: MailboxErrorCode::Malformed,
            },
        ];

        for result in results {
            // When
            let response = MailboxResponse::new(result);
            let decoded = MailboxResponse::try_from_bytes(&response.to_bytes()).unwrap();

            // Then
            assert_eq!(decoded, response);
        }
    }

    #[test]
    fn try_from_bytes__should_reject_an_unsupported_version() {
        // Given
        let mut bytes = MailboxRequest::new(MailboxOp::Register { wake: None }).to_bytes();
        bytes[0..2].copy_from_slice(&9u16.to_le_bytes());

        // When / Then
        assert_eq!(
            MailboxRequest::try_from_bytes(&bytes),
            Err(DecodeError::UnsupportedVersion { found: 9 })
        );
    }

    #[test]
    fn try_from_bytes__should_error_on_hostile_input_without_panicking() {
        let valid = MailboxRequest::new(MailboxOp::Fetch { after: 1 }).to_bytes();
        for len in [0, 1, 2, valid.len() - 1] {
            assert!(MailboxRequest::try_from_bytes(&valid[..len]).is_err());
        }
        let mut garbage = vec![1u8, 0u8];
        garbage.extend([0xFF; 32]);
        assert!(MailboxRequest::try_from_bytes(&garbage).is_err());
        assert!(MailboxResponse::try_from_bytes(&garbage).is_err());
    }

    #[test]
    fn wake_url_new__should_reject_empty_and_over_long_strings() {
        assert_eq!(WakeUrl::new(""), Err(WakeUrlError::Empty));
        assert_eq!(
            WakeUrl::new("x".repeat(MAX_WAKE_URL_BYTES + 1)),
            Err(WakeUrlError::TooLong)
        );
        assert!(WakeUrl::new("x".repeat(MAX_WAKE_URL_BYTES)).is_ok());
    }

    #[test]
    fn try_from_bytes__should_reject_a_register_whose_wake_url_breaks_the_bounds() {
        // Given: a well-formed frame, then the same frame with the URL's
        // bytes swapped for ones `WakeUrl::new` would refuse
        let valid = MailboxRequest::new(MailboxOp::Register {
            wake: Some(WakeUrl::new("x").unwrap()),
        })
        .to_bytes();
        let prefix = &valid[..valid.len() - 5]; // version, op tag, option tag
        let frame = |url: &str| {
            let mut bytes = prefix.to_vec();
            bytes.extend(borsh::to_vec(url).unwrap());
            bytes
        };

        // When / Then
        assert_eq!(
            MailboxRequest::try_from_bytes(&frame("x"))
                .unwrap()
                .to_bytes(),
            valid
        );
        for url in [String::new(), "x".repeat(MAX_WAKE_URL_BYTES + 1)] {
            assert_eq!(
                MailboxRequest::try_from_bytes(&frame(&url)),
                Err(DecodeError::Malformed)
            );
        }
    }

    #[test]
    fn wake_url_debug__should_not_print_the_url() {
        let url = WakeUrl::new("https://push.example/fcm/secret-token").unwrap();
        assert!(!format!("{url:?}").contains("secret-token"));
    }
}
