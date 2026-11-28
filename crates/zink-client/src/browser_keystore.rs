//! Device-key storage in a browser: the hex-encoded seed in an IndexedDB
//! database of its own — the browser's counterpart of `keystore`'s key
//! file, in the same format. Plaintext, as that file is; at-rest
//! encryption is one follow-up for both.
//!
//! Its own database, not a key inside the client's state: state can be
//! cleared or rebuilt without touching the identity, exactly as natively
//! the key file sits beside the state directory rather than in it.
//!
//! **A browser may evict all of this.** Storage is best-effort by default:
//! under pressure the browser can drop an origin's data, key included, and
//! with it the identity. `request_persistence` asks it not to; the answer
//! is the browser's, and an edge should say so when it is no.

use js_sys::{Promise, Reflect};
use rand_core::{OsRng, RngCore};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use zink_protocol::DeviceKey;

use crate::adapters::idb_store::IdbStore;
use crate::error::Error;
use crate::hex;
use crate::ports::store::{Get, Key, Put};

/// The one value in a keystore database.
const SEED: &str = "device.key";

/// The key stored under `name`, or an error if there is none.
pub async fn load(name: &str) -> Result<DeviceKey, Error> {
    match read(&open(name).await?, name).await? {
        Some(key) => Ok(key),
        None => Err(Error::Keystore(format!("no key stored under {name:?}"))),
    }
}

/// First-run-friendly: load if present, create otherwise — a browser has
/// no `keygen` step.
pub async fn load_or_create(name: &str) -> Result<DeviceKey, Error> {
    let store = open(name).await?;
    if let Some(key) = read(&store, name).await? {
        return Ok(key);
    }
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    store
        .put(&seed_key(), hex::encode(&seed).as_bytes())
        .await
        .map_err(|e| Error::Keystore(format!("store key under {name:?}: {e}")))?;
    Ok(DeviceKey::from_seed(seed))
}

async fn open(name: &str) -> Result<IdbStore, Error> {
    IdbStore::open(name)
        .await
        .map_err(|e| Error::Keystore(format!("open keystore {name:?}: {e}")))
}

async fn read(store: &IdbStore, name: &str) -> Result<Option<DeviceKey>, Error> {
    let stored = store
        .get(&seed_key())
        .await
        .map_err(|e| Error::Keystore(format!("read key under {name:?}: {e}")))?;
    let Some(bytes) = stored else {
        return Ok(None);
    };
    let seed = std::str::from_utf8(&bytes)
        .map_err(|e| e.to_string())
        .and_then(|text| hex::parse32(text.trim()).map_err(|e| e.to_string()))
        .map_err(|e| Error::Keystore(format!("key under {name:?}: {e}")))?;
    Ok(Some(DeviceKey::from_seed(seed)))
}

fn seed_key() -> Key {
    Key::parse(SEED).expect("a literal key")
}

/// Whether the browser has promised to keep this origin's storage — the
/// key and all client state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Persistence {
    /// Kept until the user clears it.
    Granted,
    /// Best-effort: the browser may evict it under storage pressure.
    Denied,
    /// This browser cannot say (no Storage API, or not a secure context).
    /// Treat as `Denied`.
    Unsupported,
}

/// What the browser currently promises. Asks for nothing.
pub async fn persistence() -> Persistence {
    ask("persisted").await
}

/// Ask the browser to keep this origin's storage. Some browsers decide
/// silently, some prompt the user — so call it from a user gesture.
/// Asking again after a grant is harmless.
pub async fn request_persistence() -> Persistence {
    ask("persist").await
}

/// `navigator.storage.<method>()`, which resolves to a boolean. Looked up
/// by name on the global so it works in a window and in a worker alike.
async fn ask(method: &str) -> Persistence {
    let member = |object: &JsValue, name: &str| Reflect::get(object, &JsValue::from_str(name));
    let call = || -> Option<Promise> {
        let navigator = member(&js_sys::global(), "navigator").ok()?;
        let storage = member(&navigator, "storage").ok()?;
        let method: js_sys::Function = member(&storage, method).ok()?.dyn_into().ok()?;
        method.call0(&storage).ok()?.dyn_into().ok()
    };
    let Some(promise) = call() else {
        return Persistence::Unsupported;
    };
    match JsFuture::from(promise).await.ok().and_then(|v| v.as_bool()) {
        Some(true) => Persistence::Granted,
        Some(false) => Persistence::Denied,
        None => Persistence::Unsupported,
    }
}
