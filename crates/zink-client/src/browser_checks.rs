//! Checks only a real browser can run, as plain functions for
//! `tests/browser.rs` (wasm-bindgen-test, headless) to call — behind the
//! `browser-checks` feature, so no shipped build carries them. They live
//! in the crate because they reach what an integration test cannot: the
//! store contract's clauses, and a client on a store of its choosing.
//!
//! A wasm *build* proves little: clocks, spawns and storage all compile
//! for a browser and fail only when run, so these run them.

#![allow(non_snake_case)]

use std::time::Duration;

use rand_core::{OsRng, RngCore};
use zink_protocol::{BlobDraft, BlobKind, DeviceKey};

use crate::adapters::idb_store::IdbStore;
use crate::browser_keystore::{self, Persistence};
use crate::client::{Client, ClientConfig};
use crate::error::Error;
use crate::ports::store::{Get, Key, Put};

/// The store contract (`ports/store.rs`) against the IndexedDB adapter:
/// one function per clause, each on a database of its own. A failed clause
/// panics, as it does natively.
pub mod idb_store_contract {
    use super::fresh_store;
    use crate::ports::store::contract;

    macro_rules! clauses {
        ($($clause:ident),* $(,)?) => {
            $(
                pub async fn $clause() {
                    contract::$clause(fresh_store(stringify!($clause)).await).await;
                }
            )*
        };
    }

    clauses!(
        get__should_return_none_for_an_absent_key,
        put__should_make_bytes_readable,
        put__should_store_empty_bytes_as_present,
        put__should_replace_existing_bytes,
        put__should_create_missing_parents,
        put__should_fail_under_a_value,
        put__should_fail_onto_a_directory,
        delete__should_remove_the_value,
        delete__should_succeed_for_an_absent_key,
        list__should_return_immediate_children_sorted,
        list__should_return_empty_for_a_missing_dir,
        clones__should_share_one_store,
    );
}

/// What makes the store worth having: bytes outlive the handle that wrote
/// them.
pub async fn idb_store__should_keep_bytes_across_a_reopen() {
    // Given
    let name = fresh_name("reopen");
    let key = Key::parse("contacts/ab.record").expect("key");
    let store = IdbStore::open(&name).await.expect("open");
    store.put(&key, b"kept").await.expect("put");
    drop(store);

    // When
    let reopened = IdbStore::open(&name).await.expect("reopen");

    // Then
    assert_eq!(
        reopened.get(&key).await.expect("get"),
        Some(b"kept".to_vec())
    );
}

pub async fn keystore__should_load_the_key_it_created() {
    // Given
    let name = fresh_name("keystore");
    let created = browser_keystore::load_or_create(&name)
        .await
        .expect("create");

    // When
    let again = browser_keystore::load_or_create(&name)
        .await
        .expect("load or create");
    let loaded = browser_keystore::load(&name).await.expect("load");

    // Then
    assert_eq!(again.public(), created.public());
    assert_eq!(loaded.public(), created.public());
}

pub async fn keystore__should_refuse_to_load_where_no_key_was_created() {
    let result = browser_keystore::load(&fresh_name("empty-keystore")).await;
    assert!(matches!(result, Err(Error::Keystore(_))));
}

pub async fn keystore__should_reject_a_stored_seed_that_is_not_one() {
    // Given: a keystore database holding something that is no seed
    let name = fresh_name("damaged-keystore");
    let store = IdbStore::open(&name).await.expect("open");
    store
        .put(&Key::parse("device.key").expect("key"), b"not a seed")
        .await
        .expect("put");

    // When
    let result = browser_keystore::load_or_create(&name).await;

    // Then: an error — never a panic, and never a silently replaced key
    assert!(matches!(result, Err(Error::Keystore(_))));
}

/// A reload: the same name opens the same identity on the same state.
pub async fn client__should_reopen_as_the_same_device_with_its_state() {
    // Given
    let name = fresh_name("reload");
    let client = Client::open_or_create(&name).await.expect("first open");
    let key = client.public_key();
    client
        .set_profile("ada", &[])
        .await
        .expect("set the profile");
    client.close().await;

    // When
    let reopened = Client::open_or_create(&name).await.expect("reopen");

    // Then
    assert_eq!(reopened.public_key(), key);
    assert_eq!(reopened.profile_name().await.as_deref(), Some("ada"));
    reopened.close().await;
}

/// The browser's answer is its own; what must hold is that asking yields
/// one, and that a later query agrees with it.
pub async fn persistence__should_answer_and_stay_answered() {
    // When
    let requested = browser_keystore::request_persistence().await;
    let queried = browser_keystore::persistence().await;

    // Then
    assert_ne!(requested, Persistence::Unsupported);
    assert_eq!(queried, requested);
}

/// How long the store takes at conversation scale, in milliseconds: to
/// write a conversation of `messages` envelopes, to load it back (one read
/// per message — a history render), and to list the conversations (a
/// listing sees every stored message key under them — an inbox render).
pub struct StoreTimings {
    pub write_ms: u128,
    pub load_ms: u128,
    pub list_ms: u128,
}

pub async fn time_a_long_conversation(messages: u64) -> StoreTimings {
    use n0_future::time::Instant;
    use zink_protocol::{KeyCommitment, MessageCore, MessageEnvelope, MessageId, Versioned};

    let author = DeviceKey::from_seed(fresh_seed());
    let recipient = DeviceKey::from_seed(fresh_seed()).public();
    let mut envelopes: Vec<MessageEnvelope> = Vec::new();
    for seq in 0..messages {
        let (conversation, parents) = match (envelopes.first(), envelopes.last()) {
            (Some(genesis), Some(last)) => (Some(genesis.id()), vec![last.id()]),
            _ => (None, vec![]),
        };
        let core = MessageCore {
            version: MessageCore::CURRENT,
            conversation,
            parents,
            recipients: vec![recipient],
            sender: author.public(),
            seq,
            logical: seq,
            timestamp_ms: 0,
            body: vec![0; 200],
            key_commit: KeyCommitment([0; 32]),
            blob_refs: vec![],
        };
        envelopes.push(MessageEnvelope::new(core, &author));
    }
    let conversation: MessageId = envelopes[0].id();
    let state = crate::state::ClientState::new(fresh_store("timings").await);

    let started = Instant::now();
    for envelope in &envelopes {
        state
            .store_envelope(conversation, envelope, 0)
            .await
            .expect("store");
    }
    let write_ms = started.elapsed().as_millis();

    let started = Instant::now();
    let loaded = state.load_envelopes(conversation).await.expect("load");
    let load_ms = started.elapsed().as_millis();
    assert_eq!(loaded.len(), envelopes.len());

    let started = Instant::now();
    let listed = state.conversations().await;
    let list_ms = started.elapsed().as_millis();
    assert_eq!(listed, vec![conversation]);

    StoreTimings {
        write_ms,
        load_ms,
        list_ms,
    }
}

async fn fresh_store(test: &str) -> IdbStore {
    IdbStore::open(&fresh_name(test))
        .await
        .expect("open a fresh database")
}

/// A database name no other check uses — they share one origin.
fn fresh_name(test: &str) -> String {
    format!("zink-check-{test}-{:016x}", OsRng.next_u64())
}

/// Two clients, one relay reached by key through its relay URL (the only
/// route a browser has): bob publishes a record and goes away; alice adds
/// him and sends text plus an image; bob comes back on the same database,
/// drains his mailbox and fetches the image from the relay's cache.
/// Returns a one-line summary, or the first thing that went wrong.
pub async fn deliver_through(relay_spec: &str) -> Result<String, String> {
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
    let bob_database = fresh_name("bob");
    let bob_store = IdbStore::open(&bob_database)
        .await
        .map_err(step("bob's database"))?;
    let bob = Client::open_on(DeviceKey::from_seed(bob_seed), bob_store, config())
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
    let alice_store = IdbStore::open(&fresh_name("alice"))
        .await
        .map_err(step("alice's database"))?;
    let alice = Client::open_on(DeviceKey::from_seed(fresh_seed()), alice_store, config())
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

    // Then: bob, reopened on the same database, drains it and fetches the
    // image
    let bob_store = IdbStore::open(&bob_database)
        .await
        .map_err(step("reopen bob's database"))?;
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
