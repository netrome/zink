//! Client core: everything "being a zink client" means — keystore,
//! conversation state, send/recv flows, blob push/fetch. Shared by the CLI,
//! the app, and the browser client: the whole crate builds and runs on
//! wasm32 except the file keystore and the filesystem store. Edges own presentation
//! and argument handling; this crate owns keys, state, and flows.
//! See `docs/design/client-core.md`.

// The guard against calls that compile for wasm32 and fail only when run
// there (`clippy.toml`). It can only be judged on the wasm target: natively
// `n0_future`'s spawn and clock *are* tokio's and `std`'s, the very paths
// it bans. `web/smoke/run.sh` runs clippy for wasm32.
#![cfg_attr(
    target_family = "wasm",
    deny(clippy::disallowed_methods, clippy::disallowed_types)
)]
#![cfg_attr(
    not(target_family = "wasm"),
    allow(clippy::disallowed_methods, clippy::disallowed_types)
)]

mod adapters;
mod blobs;
#[cfg(all(target_family = "wasm", feature = "browser-checks"))]
pub mod browser_checks;
#[cfg(target_family = "wasm")]
pub mod browser_keystore;
mod client;
mod error;
pub mod hex;
#[cfg(not(target_family = "wasm"))]
pub mod keystore;
mod net;
mod ports;
mod presence;
mod reach;
mod state;
mod sync;

#[cfg(target_family = "wasm")]
pub use adapters::idb_store::IdbStore;
pub use client::{
    AvatarReceipt, Client, ClientConfig, Contact, ConversationSummary, DeviceEvidence, Disavowal,
    Emoji, FlushReport, FriendView, HistoryMessage, Inbox, LastMessage, LearnedName, LensConflict,
    LensOffer, MAX_MESSAGE_REQUESTS, Names, OUTBOX_GIVE_UP_MS, PersonEntry, PersonId, Reachable,
    Reaction, ReactionMessage, ReactionOp, ReactionTarget, ReactionVerb, Received, RecordMatch,
    RecordUpdate, RecvReport, RelayFailure, RelayHealth, RelayResolution, RelaySource, RelayStatus,
    ReplyContacts, ResolvedName, SelfClaims, SendReceipt, StagedSend, SubjectAsk, WhoIsAnswer,
    WhoIsOutcome, is_op_frame, triage,
};
pub use error::Error;
pub use presence::PresenceEvent;
