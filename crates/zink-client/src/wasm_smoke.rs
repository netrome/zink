//! The wasm smoke (project 11 S2): the whole client, compiled to wasm32,
//! against a real relay — run under Node by `web/smoke/run.sh`. A wasm
//! *build* proves little: clocks, spawns and the filesystem all compile for
//! a browser and fail only when run, so this runs them.

use std::time::Duration;

use rand_core::{OsRng, RngCore};
use wasm_bindgen::prelude::*;
use zink_protocol::{BlobDraft, BlobKind, DeviceKey};

use crate::adapters::memory_store::MemoryStore;
use crate::client::{Client, ClientConfig};
use crate::error::Error;

/// Two clients, one relay reached by key through its relay URL (the only
/// route wasm has): bob publishes a record and goes away; alice adds him
/// and sends text plus an image; bob comes back on the same store, drains
/// his mailbox and fetches the image from the relay's cache. Returns a
/// one-line summary, or the first thing that went wrong.
#[wasm_bindgen]
pub async fn smoke(relay_spec: String) -> Result<String, JsError> {
    run(&relay_spec).await.map_err(|error| JsError::new(&error))
}

async fn run(relay_spec: &str) -> Result<String, String> {
    let step = |what: &'static str| move |error: Error| format!("{what}: {error}");
    let config = || ClientConfig {
        // A dial to a peer that is away costs its whole budget; keep the
        // smoke quick.
        connect_timeout: Duration::from_secs(5),
        ..ClientConfig::default()
    };
    let text = b"hello from wasm".to_vec();
    let mut image = vec![0u8; 48 * 1024];
    OsRng.fill_bytes(&mut image);

    // Given: bob, registered at the relay, then gone
    let bob_seed = fresh_seed();
    let bob_store = MemoryStore::new();
    let bob = Client::open_on(DeviceKey::from_seed(bob_seed), bob_store.clone(), config())
        .await
        .map_err(step("open bob"))?;
    bob.set_profile("bob", &[relay_spec.to_string()])
        .await
        .map_err(step("bob's profile"))?;
    bob.register_at_home_relays()
        .await
        .map_err(step("bob registers"))?;
    let bob_record = bob.my_record().await.map_err(step("bob's record"))?;
    bob.close().await;

    // When: alice sends him text and an image
    let alice = Client::open_on(
        DeviceKey::from_seed(fresh_seed()),
        MemoryStore::new(),
        config(),
    )
    .await
    .map_err(step("open alice"))?;
    alice
        .add_contact(&bob_record, Some("bob".to_string()))
        .await
        .map_err(step("alice adds bob"))?;
    let to_bob = [alice
        .resolve_contact("bob")
        .await
        .map_err(step("alice resolves bob"))?];
    let draft = BlobDraft {
        kind: BlobKind::Full,
        plaintext: image.clone(),
    };
    let receipt = alice
        .send(&to_bob, text.clone(), vec![draft])
        .await
        .map_err(step("alice sends"))?;
    if receipt.pending_relays != 0 {
        return Err(format!(
            "the relay did not take the delivery: {} pending",
            receipt.pending_relays
        ));
    }
    alice.close().await;

    // Then: bob, reopened on the same store, drains it and fetches the image
    let bob = Client::open_on(DeviceKey::from_seed(bob_seed), bob_store, config())
        .await
        .map_err(step("reopen bob"))?;
    let report = bob
        .recv(&bob.home_relays().await)
        .await
        .map_err(step("bob drains"))?;
    let [received] = report.received.as_slice() else {
        return Err(format!(
            "bob drained {} messages, expected 1",
            report.received.len()
        ));
    };
    if received.body.as_deref() != Ok(text.as_slice()) {
        return Err("bob could not open the text".to_string());
    }
    let [blob] = received.envelope.core.blob_refs.as_slice() else {
        return Err("the message lost its blob reference".to_string());
    };
    let fetched = bob
        .fetch_blob(received, &blob.hash)
        .await
        .map_err(step("bob fetches the image"))?;
    if fetched != image {
        return Err("the fetched image differs from the one sent".to_string());
    }
    bob.close().await;
    Ok(format!(
        "text and a {} KiB image delivered through the relay ({} direct)",
        image.len() / 1024,
        receipt.direct_recipients
    ))
}

fn fresh_seed() -> [u8; 32] {
    let mut seed = [0; 32];
    OsRng.fill_bytes(&mut seed);
    seed
}
