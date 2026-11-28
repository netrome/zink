//! BROWSER TIER: what only a real browser can prove about `zink-client` —
//! the IndexedDB store against the store contract, and the whole client
//! running as wasm against a real relay. Run by `web/smoke/run.sh`
//! (headless Chromium via `wasm-bindgen-test`); empty on any other target.

#![cfg(target_family = "wasm")]
#![allow(non_snake_case)]

use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use zink_client::browser_checks::{self, idb_store_contract};

wasm_bindgen_test_configure!(run_in_browser);

macro_rules! idb_store_contract {
    ($($clause:ident),* $(,)?) => {
        $(
            #[wasm_bindgen_test]
            async fn $clause() {
                idb_store_contract::$clause().await;
            }
        )*
    };
}

idb_store_contract!(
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

#[wasm_bindgen_test]
async fn idb_store__should_keep_bytes_across_a_reopen() {
    browser_checks::idb_store__should_keep_bytes_across_a_reopen().await;
}

macro_rules! browser_checks {
    ($($check:ident),* $(,)?) => {
        $(
            #[wasm_bindgen_test]
            async fn $check() {
                browser_checks::$check().await;
            }
        )*
    };
}

browser_checks!(
    keystore__should_load_the_key_it_created,
    keystore__should_refuse_to_load_where_no_key_was_created,
    keystore__should_reject_a_stored_seed_that_is_not_one,
    client__should_reopen_as_the_same_device_with_its_state,
    persistence__should_answer_and_stay_answered,
);

/// A history render is one read per message and an inbox render one
/// listing over every stored message key. Measured at 2000 messages in
/// headless Chromium (debug build): load ~270 ms, list ~10 ms — so the
/// adapter does not batch. The budgets are a tripwire for that staying
/// true, several times the measurement; run with `-- --nocapture` to see
/// the numbers.
#[wasm_bindgen_test]
async fn idb_store__should_render_a_long_conversation_within_budget() {
    // When
    let timings = browser_checks::time_a_long_conversation(2000).await;

    // Then
    wasm_bindgen_test::console_log!(
        "2000 messages: write {} ms, load {} ms, list conversations {} ms",
        timings.write_ms,
        timings.load_ms,
        timings.list_ms
    );
    assert!(timings.load_ms < 2000, "load took {} ms", timings.load_ms);
    assert!(timings.list_ms < 500, "list took {} ms", timings.list_ms);
}

/// REAL-NETWORK SMOKE: two clients as wasm, through the relay
/// `web/smoke/run.sh` started and named at build time.
#[wasm_bindgen_test]
async fn client__should_deliver_text_and_an_image_through_a_relay() {
    let Some(relay) = option_env!("ZINK_SMOKE_RELAY") else {
        panic!("ZINK_SMOKE_RELAY names the relay to use — run web/smoke/run.sh");
    };
    if let Err(failure) = browser_checks::deliver_through(relay).await {
        panic!("{failure}");
    }
}
