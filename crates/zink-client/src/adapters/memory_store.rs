//! The store port over process memory: state that lives exactly as long as
//! the process. Not a production store — nothing survives a reload — but a
//! real one: it keeps the whole contract, so a `Client` on it behaves as it
//! would on disk. It is what the wasm smoke runs on (Node has no IndexedDB).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::ports::store::{Delete, Get, Key, List, Put, Segment, StorageError, StoreOp};

/// Cheap to clone — clones share the one map.
#[derive(Debug, Clone, Default)]
pub struct MemoryStore {
    values: Arc<Mutex<BTreeMap<Key, Vec<u8>>>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The map guards no invariant a panic could break mid-update (every
    /// write is one insert or remove), so a poisoned lock is still usable.
    fn values(&self) -> MutexGuard<'_, BTreeMap<Key, Vec<u8>>> {
        self.values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Whether `key` lies strictly below `dir`.
fn is_under(key: &Key, dir: &Key) -> bool {
    key.segments().len() > dir.segments().len() && key.segments().starts_with(dir.segments())
}

impl Get for MemoryStore {
    async fn get(&self, key: &Key) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.values().get(key).cloned())
    }
}

impl Put for MemoryStore {
    async fn put(&self, key: &Key, bytes: &[u8]) -> Result<(), StorageError> {
        let mut values = self.values();
        // A key names a value or a directory, never both.
        let conflict = values
            .keys()
            .find(|held| is_under(key, held) || is_under(held, key));
        if let Some(held) = conflict {
            let detail = if is_under(key, held) {
                format!("{held} is a value, not a directory")
            } else {
                "is a directory".to_string()
            };
            return Err(StorageError {
                op: StoreOp::Put,
                key: key.clone(),
                detail,
            });
        }
        values.insert(key.clone(), bytes.to_vec());
        Ok(())
    }
}

impl Delete for MemoryStore {
    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        self.values().remove(key);
        Ok(())
    }
}

impl List for MemoryStore {
    async fn list(&self, dir: &Key) -> Result<Vec<Segment>, StorageError> {
        let depth = dir.segments().len();
        let children: BTreeSet<Segment> = self
            .values()
            .keys()
            .filter(|key| is_under(key, dir))
            .map(|key| key.segments()[depth].clone())
            .collect();
        Ok(children.into_iter().collect())
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::ports::store::contract::store_contract;

    store_contract!(fixture);

    fn fixture(_test: &str) -> (MemoryStore, ()) {
        (MemoryStore::new(), ())
    }
}
