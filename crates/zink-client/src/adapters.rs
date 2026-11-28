//! The adapters: the ports implemented against the real world. The module
//! boundary is the audit line — nothing outside `adapters/` names an iroh
//! type, reads a real clock, draws timing entropy, or touches the
//! filesystem. Two deliberate exceptions: crypto randomness (see
//! `crate::ports::rng`) and the keystore (private keys — ADR 0004's
//! storage addendum).
//!
//! Everything here builds and runs on wasm32 except `fs_store`, which is
//! native-only: `std::fs` compiles for a browser and fails every call.

#[cfg(not(target_family = "wasm"))]
pub(crate) mod fs_store;
pub(crate) mod iroh;
pub(crate) mod memory_store;
pub(crate) mod system_clock;
pub(crate) mod system_rng;

/// The store a client keeps its state in when nothing says otherwise.
#[cfg(not(target_family = "wasm"))]
pub(crate) type DefaultStore = fs_store::FsStore;
/// On wasm32 there is no persistent store yet (IndexedDB is project 11
/// S3), and nothing constructs a client on the default there.
#[cfg(target_family = "wasm")]
pub(crate) type DefaultStore = memory_store::MemoryStore;
