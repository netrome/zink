//! zink-relay: mailbox service over a custom iroh ALPN.
//!
//! Untrusted infrastructure — sees ciphertext + minimal metadata, never
//! content. Domain logic in `mailbox`, storage port in `store`, iroh edge
//! in `net`; the wake rule and its port in `wake`, its HTTP adapter in
//! `http_wake`.

pub mod admission;
pub mod blobs;
pub mod clock;
pub mod fs;
pub mod http_wake;
pub mod mailbox;
pub mod net;
pub mod store;
#[cfg(test)]
mod testutil;
pub mod wake;
