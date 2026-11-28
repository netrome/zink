//! The adapters: the ports implemented against the real world. The module
//! boundary is the audit line — nothing outside `adapters/` names an iroh
//! type, reads a real clock, draws timing entropy, or touches the
//! filesystem. Two deliberate exceptions: crypto randomness (see
//! `crate::ports::rng`) and the keystore (private keys — ADR 0004's
//! storage addendum).
//!
//! Two stores, one per platform: `fs_store` is native-only (`std::fs`
//! compiles for a browser and fails every call) and `idb_store` is
//! browser-only. Everything else builds and runs on both.

#[cfg(not(target_family = "wasm"))]
pub(crate) mod fs_store;
#[cfg(target_family = "wasm")]
pub(crate) mod idb_store;
pub(crate) mod iroh;
pub(crate) mod system_clock;
pub(crate) mod system_rng;

/// The store a client keeps its state in when nothing says otherwise.
#[cfg(not(target_family = "wasm"))]
pub(crate) type DefaultStore = fs_store::FsStore;
#[cfg(target_family = "wasm")]
pub(crate) type DefaultStore = idb_store::IdbStore;
