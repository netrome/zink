//! The store port over the browser's IndexedDB: one database per store,
//! one object store inside it, each key stored under its `/`-joined path
//! with the bytes as the value. A "directory" is nothing but a shared key
//! prefix, so `list` is a key-range query.
//!
//! **The handle never crosses the port.** IndexedDB objects are JS values
//! and are not `Send`, while the port's futures are. So the database lives
//! in one task (`serve`) and an `IdbStore` is only a channel to it: every
//! operation is a message out and a reply back, both `Send`.
//!
//! **Every operation issues all its requests before it first awaits.**
//! A transaction commits by itself once it has no pending request, and
//! whether it stays open across an `await` is the browser's call. Nothing
//! here depends on that: the one conditional write (`put`, which must
//! refuse a key that is already a directory or lies under a value) decides
//! inside the request callbacks, by aborting the transaction it shares
//! with the write.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use js_sys::{Array, Reflect, Uint8Array};
use tokio::sync::{mpsc, oneshot};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::{Closure, JsValue};
use web_sys::{
    DomException, IdbDatabase, IdbFactory, IdbKeyRange, IdbRequest, IdbTransaction,
    IdbTransactionMode,
};

use crate::error::Error;
use crate::ports::store::{Delete, Get, Key, List, Put, Segment, StorageError, StoreOp};

/// The one object store inside each database.
const VALUES: &str = "values";

/// Cheap to clone — clones share the one database. It closes when the last
/// clone is dropped.
#[derive(Debug, Clone)]
pub struct IdbStore {
    ops: mpsc::UnboundedSender<Op>,
}

type Reply<T> = oneshot::Sender<Result<T, String>>;

enum Op {
    Get(Key, Reply<Option<Vec<u8>>>),
    Put(Key, Vec<u8>, Reply<()>),
    Delete(Key, Reply<()>),
    List(Key, Reply<Vec<Segment>>),
}

impl IdbStore {
    /// Open (creating on first use) the database called `name` in this
    /// origin. Everything a client stores lives in it; two stores opened
    /// under one name share their contents.
    pub async fn open(name: &str) -> Result<Self, Error> {
        let database = open_database(name)
            .await
            .map_err(|detail| Error::Storage(format!("open IndexedDB {name:?}: {detail}")))?;
        let (ops, mut inbox) = mpsc::unbounded_channel();
        n0_future::task::spawn(async move {
            // One task per operation: IndexedDB orders overlapping
            // transactions itself, so a slow read never queues a write.
            while let Some(op) = inbox.recv().await {
                n0_future::task::spawn(serve(database.clone(), op));
            }
            database.close();
        });
        Ok(IdbStore { ops })
    }

    /// One operation, there and back.
    async fn ask<T>(
        &self,
        op: StoreOp,
        key: &Key,
        request: impl FnOnce(Reply<T>) -> Op,
    ) -> Result<T, StorageError> {
        let failure = |detail: String| StorageError {
            op,
            key: key.clone(),
            detail,
        };
        let (reply, answer) = oneshot::channel();
        self.ops
            .send(request(reply))
            .map_err(|_| failure("the database task is gone".to_string()))?;
        answer
            .await
            .map_err(|_| failure("the database task dropped the request".to_string()))?
            .map_err(failure)
    }
}

impl Get for IdbStore {
    async fn get(&self, key: &Key) -> Result<Option<Vec<u8>>, StorageError> {
        self.ask(StoreOp::Get, key, |reply| Op::Get(key.clone(), reply))
            .await
    }
}

impl Put for IdbStore {
    async fn put(&self, key: &Key, bytes: &[u8]) -> Result<(), StorageError> {
        let bytes = bytes.to_vec();
        self.ask(StoreOp::Put, key, |reply| {
            Op::Put(key.clone(), bytes, reply)
        })
        .await
    }
}

impl Delete for IdbStore {
    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        self.ask(StoreOp::Delete, key, |reply| Op::Delete(key.clone(), reply))
            .await
    }
}

impl List for IdbStore {
    async fn list(&self, dir: &Key) -> Result<Vec<Segment>, StorageError> {
        self.ask(StoreOp::List, dir, |reply| Op::List(dir.clone(), reply))
            .await
    }
}

async fn serve(database: IdbDatabase, op: Op) {
    // A caller that stopped waiting has dropped its end; nothing to tell.
    match op {
        Op::Get(key, reply) => drop(reply.send(get(&database, &key).await)),
        Op::Put(key, bytes, reply) => drop(reply.send(put(&database, &key, &bytes).await)),
        Op::Delete(key, reply) => drop(reply.send(delete(&database, &key).await)),
        Op::List(dir, reply) => drop(reply.send(list(&database, &dir).await)),
    }
}

async fn get(database: &IdbDatabase, key: &Key) -> Result<Option<Vec<u8>>, String> {
    let transaction = begin(database, IdbTransactionMode::Readonly)?;
    let request = values(&transaction)?.get(&path(key)).map_err(describe)?;
    let value = succeeded(&request).await?;
    // An absent key reads as `undefined`.
    Ok((!value.is_undefined()).then(|| Uint8Array::new(&value).to_vec()))
}

async fn put(database: &IdbDatabase, key: &Key, bytes: &[u8]) -> Result<(), String> {
    let transaction = begin(database, IdbTransactionMode::Readwrite)?;
    let store = values(&transaction)?;
    // A key names a value or a directory, never both. Each check counts
    // what would conflict and, from inside its own callback, aborts the
    // transaction the write below belongs to — so the write and its
    // precondition are one atomic step, with no await between them.
    let conflict: Rc<RefCell<Option<String>>> = Rc::default();
    let mut checks = Vec::new();
    let mut refuse_if_any = |request: IdbRequest, detail: String| {
        let (conflict, transaction, counted) =
            (conflict.clone(), transaction.clone(), request.clone());
        let check = Closure::<dyn FnMut()>::new(move || {
            let found = counted.result().ok().and_then(|n| n.as_f64());
            if found.is_some_and(|n| n > 0.0) && conflict.borrow().is_none() {
                *conflict.borrow_mut() = Some(detail.clone());
                let _ = transaction.abort();
            }
        });
        request.set_onsuccess(Some(check.as_ref().unchecked_ref()));
        checks.push((request, check));
    };
    let segments = key.segments();
    for depth in 1..segments.len() {
        let ancestor = joined(&segments[..depth]);
        let held = store
            .count_with_key(&JsValue::from_str(&ancestor))
            .map_err(describe)?;
        refuse_if_any(held, format!("{ancestor} is a value, not a directory"));
    }
    let below = store.count_with_key(&under(key)?).map_err(describe)?;
    refuse_if_any(below, "is a directory".to_string());
    store
        .put_with_key(&Uint8Array::from(bytes), &path(key))
        .map_err(describe)?;
    let outcome = committed(&transaction).await;
    for (request, _check) in &checks {
        request.set_onsuccess(None);
    }
    match conflict.take() {
        Some(detail) => Err(detail),
        None => outcome,
    }
}

async fn delete(database: &IdbDatabase, key: &Key) -> Result<(), String> {
    let transaction = begin(database, IdbTransactionMode::Readwrite)?;
    values(&transaction)?.delete(&path(key)).map_err(describe)?;
    committed(&transaction).await
}

async fn list(database: &IdbDatabase, dir: &Key) -> Result<Vec<Segment>, String> {
    let transaction = begin(database, IdbTransactionMode::Readonly)?;
    let request = values(&transaction)?
        .get_all_keys_with_key(&under(dir)?)
        .map_err(describe)?;
    let keys = Array::from(&succeeded(&request).await?);
    // Every key below `dir`, however deep; a child is the segment right
    // after the prefix. The set dedups a directory's many descendants and
    // sorts.
    let prefix_len = joined(dir.segments()).len() + 1;
    let children: BTreeSet<Segment> = keys
        .iter()
        .filter_map(|key| key.as_string())
        .filter_map(|key| {
            let child = key.get(prefix_len..)?.split('/').next()?;
            Segment::new(child).ok()
        })
        .collect();
    Ok(children.into_iter().collect())
}

fn begin(database: &IdbDatabase, mode: IdbTransactionMode) -> Result<IdbTransaction, String> {
    database
        .transaction_with_str_and_mode(VALUES, mode)
        .map_err(describe)
}

fn values(transaction: &IdbTransaction) -> Result<web_sys::IdbObjectStore, String> {
    transaction.object_store(VALUES).map_err(describe)
}

fn joined(segments: &[Segment]) -> String {
    let names: Vec<&str> = segments.iter().map(Segment::as_str).collect();
    names.join("/")
}

/// The stored form of a key: its `/`-joined path.
fn path(key: &Key) -> JsValue {
    JsValue::from_str(&joined(key.segments()))
}

/// Every stored path strictly below `dir`: `[dir/, dir0)`. `0` is the
/// character after `/`, and no segment contains either, so the range holds
/// exactly the paths that start with `dir/`.
fn under(dir: &Key) -> Result<JsValue, String> {
    let dir = joined(dir.segments());
    IdbKeyRange::bound_with_lower_open_and_upper_open(
        &JsValue::from_str(&format!("{dir}/")),
        &JsValue::from_str(&format!("{dir}0")),
        false,
        true,
    )
    .map(JsValue::from)
    .map_err(describe)
}

/// One-shot event handlers that report through a channel. Held by the
/// awaiting future and detached before they drop, so the browser never
/// calls a handler that is gone.
struct Outcome {
    arrived: oneshot::Receiver<bool>,
    succeed: Closure<dyn FnMut()>,
    fail: Closure<dyn FnMut()>,
}

impl Outcome {
    fn new() -> Self {
        let (tell, arrived) = oneshot::channel();
        let tell = Rc::new(Cell::new(Some(tell)));
        let report = |succeeded: bool| {
            let tell = tell.clone();
            Closure::<dyn FnMut()>::new(move || {
                if let Some(tell) = tell.take() {
                    let _ = tell.send(succeeded);
                }
            })
        };
        Outcome {
            succeed: report(true),
            fail: report(false),
            arrived,
        }
    }
}

/// The request's result, once it has one.
async fn succeeded(request: &IdbRequest) -> Result<JsValue, String> {
    let outcome = Outcome::new();
    request.set_onsuccess(Some(outcome.succeed.as_ref().unchecked_ref()));
    request.set_onerror(Some(outcome.fail.as_ref().unchecked_ref()));
    let succeeded = outcome.arrived.await.unwrap_or(false);
    request.set_onsuccess(None);
    request.set_onerror(None);
    if succeeded {
        request.result().map_err(describe)
    } else {
        Err(why(request.error().ok().flatten()))
    }
}

/// Resolves once the transaction has durably committed, or with why it
/// did not.
async fn committed(transaction: &IdbTransaction) -> Result<(), String> {
    let outcome = Outcome::new();
    transaction.set_oncomplete(Some(outcome.succeed.as_ref().unchecked_ref()));
    transaction.set_onabort(Some(outcome.fail.as_ref().unchecked_ref()));
    let committed = outcome.arrived.await.unwrap_or(false);
    transaction.set_oncomplete(None);
    transaction.set_onabort(None);
    if committed {
        Ok(())
    } else {
        Err(why(transaction.error()))
    }
}

async fn open_database(name: &str) -> Result<IdbDatabase, String> {
    let factory: IdbFactory = Reflect::get(&js_sys::global(), &JsValue::from_str("indexedDB"))
        .ok()
        .and_then(|factory| factory.dyn_into().ok())
        .ok_or("this environment has no IndexedDB")?;
    let request = factory.open_with_u32(name, 1).map_err(describe)?;
    // First open of this name: lay out the one object store.
    let opening = request.clone();
    let lay_out = Closure::<dyn FnMut()>::new(move || {
        if let Some(database) = opening
            .result()
            .ok()
            .and_then(|database| database.dyn_into::<IdbDatabase>().ok())
        {
            let _ = database.create_object_store(VALUES);
        }
    });
    request.set_onupgradeneeded(Some(lay_out.as_ref().unchecked_ref()));
    let opened = succeeded(&request).await;
    request.set_onupgradeneeded(None);
    opened?
        .dyn_into()
        .map_err(|_| "open did not yield a database".to_string())
}

fn why(error: Option<DomException>) -> String {
    match error {
        Some(error) => format!("{}: {}", error.name(), error.message()),
        None => "aborted".to_string(),
    }
}

fn describe(error: JsValue) -> String {
    match error.dyn_into::<DomException>() {
        Ok(error) => why(Some(error)),
        Err(other) => format!("{other:?}"),
    }
}
