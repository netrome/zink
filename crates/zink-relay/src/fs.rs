//! On-disk mailbox store (slice B5): the second `MailboxStore` adapter.
//!
//! Layout: one directory per registered mailbox (hex of its key), one file
//! per envelope. Item metadata lives in the *filename* —
//! `<cursor:020>-<deposited-unix-ms:020>-<message-id-hex>.env` — and the
//! file content is the envelope's canonical wire bytes, so nothing here
//! invents a serialization format. Timestamps are wall-clock: they must
//! survive restarts, which `Instant` cannot.
//!
//! I/O is synchronous `std::fs` inside the async methods: items are a few
//! KiB and mailboxes hold tens of messages at friends-scale — not worth a
//! blocking-pool round-trip per call yet.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use zink_protocol::{MessageEnvelope, PublicKey, WakeUrl};

use crate::clock::{SystemClock, WallClock};
use crate::store::{DEFAULT_MAILBOX_RETENTION, MailboxStore};

pub struct FsMailboxStore<W: WallClock = SystemClock> {
    root: PathBuf,
    retention: Duration,
    max_items: usize,
    max_bytes: u64,
    clock: W,
    /// Serializes mutations: concurrent deposits must not race the
    /// scan-then-write cursor/dedup logic (the in-memory store gets the
    /// same guarantee from its data mutex).
    lock: Mutex<()>,
}

impl FsMailboxStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_clock(root, DEFAULT_MAILBOX_RETENTION, SystemClock)
    }
}

impl<W: WallClock> FsMailboxStore<W> {
    pub fn with_clock(root: impl Into<PathBuf>, retention: Duration, clock: W) -> Self {
        Self::with_config(
            root,
            retention,
            crate::store::DEFAULT_MAILBOX_MAX_ITEMS,
            clock,
        )
    }

    pub fn with_config(
        root: impl Into<PathBuf>,
        retention: Duration,
        max_items: usize,
        clock: W,
    ) -> Self {
        Self::with_caps(
            root,
            retention,
            max_items,
            crate::store::DEFAULT_MAILBOX_MAX_BYTES,
            clock,
        )
    }

    pub fn with_caps(
        root: impl Into<PathBuf>,
        retention: Duration,
        max_items: usize,
        max_bytes: u64,
        clock: W,
    ) -> Self {
        Self {
            root: root.into(),
            retention,
            max_items,
            max_bytes,
            clock,
            lock: Mutex::new(()),
        }
    }

    fn mailbox_dir(&self, mailbox: &PublicKey) -> PathBuf {
        self.root.join(hex(&mailbox.0))
    }

    /// Bump and persist the mailbox's monotonic deposit counter. Held under
    /// the store lock by the sole caller (`append`), so read-modify-write is
    /// race-free. The `cursor` file has no `.env` suffix, so `live_items`
    /// ignores it.
    fn next_cursor(&self, dir: &Path) -> io::Result<u64> {
        let path = dir.join("cursor");
        let last: u64 = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let next = last + 1;
        write_atomic(&path, next.to_string().as_bytes())?;
        Ok(next)
    }

    /// All live items in a mailbox, oldest first. Expired files are deleted
    /// on the way (the lazy purge, same as the in-memory store).
    fn live_items(&self, dir: &Path) -> Vec<ItemName> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let now_ms = self.clock.now_ms();
        let retention_ms = self.retention.as_millis() as u64;
        let mut items: Vec<ItemName> = entries
            .filter_map(|entry| ItemName::parse(&entry.ok()?.file_name().to_string_lossy()))
            .collect();
        items.retain(|item| {
            let expired = now_ms.saturating_sub(item.deposited_ms) >= retention_ms;
            if expired {
                let _ = std::fs::remove_file(dir.join(item.file_name()));
            }
            !expired
        });
        items.sort_by_key(|item| item.cursor);
        items
    }
}

impl<W: WallClock> std::fmt::Debug for FsMailboxStore<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsMailboxStore")
            .field("root", &self.root)
            .field("retention", &self.retention)
            .finish_non_exhaustive()
    }
}

impl<W: WallClock> MailboxStore for FsMailboxStore<W> {
    async fn register(&self, mailbox: PublicKey) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap();
        std::fs::create_dir_all(self.mailbox_dir(&mailbox))
    }

    async fn append(
        &self,
        mailbox: PublicKey,
        envelope: MessageEnvelope,
    ) -> io::Result<Option<u64>> {
        let _guard = self.lock.lock().unwrap();
        let dir = self.mailbox_dir(&mailbox);
        if !dir.is_dir() {
            return Ok(None); // not registered — deliberate no-op
        }
        let items = self.live_items(&dir);
        let id = hex(&envelope.id().0);
        if items.iter().any(|item| item.id_hex == id) {
            return Ok(None); // duplicate — idempotent retry
        }
        if items.len() >= self.max_items {
            return Ok(None); // full mailbox — best-effort skip, never an error
        }
        // Byte cap (R1): sizes come from the filesystem, so a mailbox full of
        // 1 MiB envelopes is bounded even well under the item cap.
        let held: u64 = items
            .iter()
            .filter_map(|item| std::fs::metadata(dir.join(item.file_name())).ok())
            .map(|meta| meta.len())
            .sum();
        if held + envelope.to_bytes().len() as u64 > self.max_bytes {
            return Ok(None); // over the byte cap — same best-effort skip
        }
        // Cursor is a persistent per-mailbox high-water mark, NOT derived
        // from live items: a full drain (ack or TTL purge) must not reset it,
        // or a client persisting its fetch cursor would silently miss the
        // next deposit (mailbox-wire-protocol.md: "monotonic deposit index").
        let cursor = self.next_cursor(&dir)?;
        let name = ItemName {
            cursor,
            deposited_ms: self.clock.now_ms(),
            id_hex: id,
        };
        write_atomic(&dir.join(name.file_name()), &envelope.to_bytes())?;
        Ok(Some(cursor))
    }

    async fn set_wake_url(&self, mailbox: PublicKey, wake: Option<WakeUrl>) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap();
        let dir = self.mailbox_dir(&mailbox);
        if !dir.is_dir() {
            return Ok(()); // not registered — deliberate no-op
        }
        let path = dir.join(WAKE_FILE);
        match wake {
            Some(wake) => write_atomic(&path, wake.as_str().as_bytes()),
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
    }

    async fn wake_url(&self, mailbox: PublicKey) -> io::Result<Option<WakeUrl>> {
        let _guard = self.lock.lock().unwrap();
        match std::fs::read_to_string(self.mailbox_dir(&mailbox).join(WAKE_FILE)) {
            // A file that no longer passes the bounds reads as "none": the
            // device's next `Register` rewrites it.
            Ok(url) => Ok(WakeUrl::new(url).ok()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn fetch(
        &self,
        mailbox: PublicKey,
        after: u64,
    ) -> io::Result<Vec<(u64, MessageEnvelope)>> {
        let _guard = self.lock.lock().unwrap();
        let dir = self.mailbox_dir(&mailbox);
        // Individual unreadable/undecodable files are skipped, not fatal:
        // best-effort delivery of everything that is intact.
        Ok(self
            .live_items(&dir)
            .into_iter()
            .filter(|item| item.cursor > after)
            .filter_map(|item| {
                let bytes = std::fs::read(dir.join(item.file_name())).ok()?;
                Some((item.cursor, MessageEnvelope::try_from_bytes(&bytes).ok()?))
            })
            .collect())
    }

    async fn ack(&self, mailbox: PublicKey, up_to: u64) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap();
        let dir = self.mailbox_dir(&mailbox);
        for item in self.live_items(&dir) {
            if item.cursor <= up_to {
                std::fs::remove_file(dir.join(item.file_name()))?;
            }
        }
        Ok(())
    }

    async fn registered_count(&self) -> io::Result<usize> {
        let _guard = self.lock.lock().unwrap();
        // One directory per mailbox; a fresh data dir has none yet.
        Ok(match std::fs::read_dir(&self.root) {
            Ok(entries) => entries.filter(|e| e.is_ok()).count(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e),
        })
    }

    async fn is_registered(&self, mailbox: PublicKey) -> io::Result<bool> {
        let _guard = self.lock.lock().unwrap();
        Ok(self.mailbox_dir(&mailbox).is_dir())
    }
}

/// The mailbox's wake URL, as its raw string. Like `cursor`, it has no
/// `.env` suffix, so `live_items` ignores it.
const WAKE_FILE: &str = "wake";

/// Write via temp file + rename so a crash never leaves a truncated item.
/// (Same-directory rename is atomic on POSIX; the pid suffix keeps two
/// processes on one data dir from clobbering each other's temp file.)
///
/// A pid-only temp name is deliberate and sufficient *here*: every mutation
/// runs under `FsMailboxStore`'s mutex, so two writes to one path never
/// overlap within this process. (The client's `write_atomic` needs a
/// per-write counter because its `ClientState` has no such lock — do not
/// "sync" the two; that would imply a race this store doesn't have.)
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.to_path_buf();
    tmp.set_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// The filename scheme, parsed and rendered in one place.
#[derive(Debug, PartialEq, Eq)]
struct ItemName {
    cursor: u64,
    deposited_ms: u64,
    id_hex: String,
}

impl ItemName {
    fn file_name(&self) -> String {
        format!(
            "{:020}-{:020}-{}.env",
            self.cursor, self.deposited_ms, self.id_hex
        )
    }

    fn parse(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".env")?;
        let (cursor, rest) = stem.split_at_checked(20)?;
        let (deposited, id_hex) = rest.strip_prefix('-')?.split_at_checked(20)?;
        Some(Self {
            cursor: cursor.parse().ok()?,
            deposited_ms: deposited.parse().ok()?,
            id_hex: id_hex.strip_prefix('-')?.to_string(),
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use zink_protocol::{DeviceKey, KeyCommitment, MessageCore, Versioned};

    use super::*;
    use crate::testutil::test_wall_clock;

    fn temp_root(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("zink-fsmailbox-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn envelope(recipient: PublicKey, body: &[u8]) -> MessageEnvelope {
        let sender = DeviceKey::from_seed([1; 32]);
        let core = MessageCore {
            version: MessageCore::CURRENT,
            conversation: None,
            parents: vec![],
            recipients: vec![recipient],
            sender: sender.public(),
            seq: 0,
            logical: 0,
            timestamp_ms: 0,
            body: body.to_vec(),
            key_commit: KeyCommitment([0; 32]),
            blob_refs: vec![],
        };
        MessageEnvelope::new(core, &sender)
    }

    #[test]
    fn item_name__should_roundtrip_through_the_filename() {
        // Given
        let name = ItemName {
            cursor: 42,
            deposited_ms: 1_700_000_000_000,
            id_hex: "ab".repeat(32),
        };

        // When / Then
        assert_eq!(ItemName::parse(&name.file_name()), Some(name));
        assert_eq!(ItemName::parse("garbage"), None);
        assert_eq!(ItemName::parse(".env"), None);
    }

    #[tokio::test]
    async fn fetch__should_return_messages_deposited_before_a_restart() {
        // Given: a store that deposits, then is dropped
        let root = temp_root("restart");
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        let deposited = envelope(mailbox, b"survives");
        {
            let store = FsMailboxStore::new(&root);
            store.register(mailbox).await.unwrap();
            store.append(mailbox, deposited.clone()).await.unwrap();
        }

        // When: a fresh store opens the same directory
        let store = FsMailboxStore::new(&root);
        let items = store.fetch(mailbox, 0).await.unwrap();

        // Then
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].1, deposited);

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn fetch__should_drop_items_past_the_retention_backstop() {
        // Given
        let root = temp_root("retention");
        let (now, clock) = test_wall_clock();
        let store = FsMailboxStore::with_clock(&root, Duration::from_secs(100), clock);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        store.register(mailbox).await.unwrap();
        store
            .append(mailbox, envelope(mailbox, b"old"))
            .await
            .unwrap();

        // When
        *now.lock().unwrap() += 101_000;

        // Then: purged, including the item file on disk (the persistent
        // `cursor` marker file legitimately remains).
        assert!(store.fetch(mailbox, 0).await.unwrap().is_empty());
        let item_files = std::fs::read_dir(store.mailbox_dir(&mailbox))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "env"))
            .count();
        assert_eq!(item_files, 0);

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn append__should_dedup_and_ack_should_delete() {
        // Given
        let root = temp_root("dedup-ack");
        let store = FsMailboxStore::new(&root);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        store.register(mailbox).await.unwrap();
        let first = envelope(mailbox, b"one");
        store.append(mailbox, first.clone()).await.unwrap();
        store.append(mailbox, first).await.unwrap(); // retry
        store
            .append(mailbox, envelope(mailbox, b"two"))
            .await
            .unwrap();

        // When
        let items = store.fetch(mailbox, 0).await.unwrap();

        // Then: deduped, cursors monotonic
        assert_eq!(items.len(), 2);
        assert!(items[0].0 < items[1].0);

        // And: ack up to the first drops only the first
        store.ack(mailbox, items[0].0).await.unwrap();
        let remaining = store.fetch(mailbox, 0).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].1.core.body, b"two");

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn append__should_skip_unregistered_mailboxes() {
        let root = temp_root("unregistered");
        let store = FsMailboxStore::new(&root);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        store
            .append(mailbox, envelope(mailbox, b"void"))
            .await
            .unwrap();
        assert!(store.fetch(mailbox, 0).await.unwrap().is_empty());
        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn append__should_skip_deposits_into_a_full_mailbox() {
        // Given: a mailbox capped at 2 items
        let root = temp_root("cap");
        let (_, clock) = test_wall_clock();
        let store = FsMailboxStore::with_config(&root, Duration::from_secs(100), 2, clock);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        store.register(mailbox).await.unwrap();
        for body in [b"one".as_slice(), b"two", b"three"] {
            store
                .append(mailbox, envelope(mailbox, body))
                .await
                .unwrap();
        }

        // Then: the third deposit was skipped
        assert_eq!(store.fetch(mailbox, 0).await.unwrap().len(), 2);

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn append__should_skip_deposits_over_the_byte_cap() {
        // Given: a generous item cap but a tight byte cap (R1) — on disk the
        // held size comes from filesystem metadata, a different code path
        // from the in-memory store's, so it gets its own test. The `cursor`
        // file must not be counted: it isn't an `.env`, so `live_items`
        // never yields it.
        let root = temp_root("byte-cap");
        let (_, clock) = test_wall_clock();
        let store = FsMailboxStore::with_caps(&root, Duration::from_secs(100), 1024, 2048, clock);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        store.register(mailbox).await.unwrap();

        // When: 512-byte bodies are deposited well past the byte budget
        for i in 0..20u8 {
            let mut body = vec![0u8; 512];
            body[0] = i; // distinct ids
            store
                .append(mailbox, envelope(mailbox, &body))
                .await
                .unwrap();
        }

        // Then: bounded by bytes, nowhere near the 1024-item cap
        let held = store.fetch(mailbox, 0).await.unwrap();
        assert!(!held.is_empty(), "some mail got through");
        assert!(held.len() < 20, "the byte cap stopped the rest");
        let bytes: usize = held.iter().map(|(_, e)| e.to_bytes().len()).sum();
        assert!(bytes <= 2048, "held {bytes} bytes, over the cap");

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn registered_count__should_count_mailboxes_and_start_at_zero() {
        // Given: a data dir with no mailboxes yet (a fresh relay — the count
        // backing the service's ceiling must not error on a missing dir)
        let root = temp_root("count");
        let (_, clock) = test_wall_clock();
        let store = FsMailboxStore::with_config(&root, Duration::from_secs(100), 8, clock);
        assert_eq!(store.registered_count().await.unwrap(), 0);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        assert!(!store.is_registered(mailbox).await.unwrap());

        // When
        store.register(mailbox).await.unwrap();
        store
            .register(DeviceKey::from_seed([3; 32]).public())
            .await
            .unwrap();

        // Then
        assert_eq!(store.registered_count().await.unwrap(), 2);
        assert!(store.is_registered(mailbox).await.unwrap());

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn append__cursor_should_not_reset_after_a_full_drain() {
        // Given: a deposit that is then fully acked away
        let root = temp_root("cursor-drain");
        let store = FsMailboxStore::new(&root);
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        store.register(mailbox).await.unwrap();
        store
            .append(mailbox, envelope(mailbox, b"first"))
            .await
            .unwrap();
        let first_cursor = store.fetch(mailbox, 0).await.unwrap()[0].0;
        store.ack(mailbox, first_cursor).await.unwrap();
        assert!(store.fetch(mailbox, 0).await.unwrap().is_empty());

        // When: a new message is deposited into the now-empty mailbox
        store
            .append(mailbox, envelope(mailbox, b"second"))
            .await
            .unwrap();

        // Then: its cursor is strictly greater — a client that persisted
        // `first_cursor` and fetches after it still sees the new message.
        let after = store.fetch(mailbox, first_cursor).await.unwrap();
        assert_eq!(after.len(), 1);
        assert!(after[0].0 > first_cursor);
        assert_eq!(after[0].1.core.body, b"second");

        std::fs::remove_dir_all(&root).expect("clean up temp dir");
    }

    #[tokio::test]
    async fn set_wake_url__should_persist_replace_and_clear() {
        // Given
        let root = temp_root("wake-url");
        let (_, clock) = test_wall_clock();
        let mailbox = DeviceKey::from_seed([2; 32]).public();
        let url = |s: &str| Some(WakeUrl::new(s).unwrap());
        {
            let store = FsMailboxStore::with_clock(&root, DEFAULT_MAILBOX_RETENTION, clock.clone());
            store.register(mailbox).await.unwrap();
            store
                .set_wake_url(mailbox, url("https://a.example/1"))
                .await
                .unwrap();
            store
                .set_wake_url(mailbox, url("https://a.example/2"))
                .await
                .unwrap();
        }

        // When: a fresh store over the same directory
        let store = FsMailboxStore::with_clock(&root, DEFAULT_MAILBOX_RETENTION, clock);

        // Then: the latest URL survived, and is not mistaken for an envelope
        assert_eq!(
            store.wake_url(mailbox).await.unwrap(),
            url("https://a.example/2")
        );
        assert!(store.fetch(mailbox, 0).await.unwrap().is_empty());

        // And: clearing is idempotent
        store.set_wake_url(mailbox, None).await.unwrap();
        store.set_wake_url(mailbox, None).await.unwrap();
        assert_eq!(store.wake_url(mailbox).await.unwrap(), None);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn set_wake_url__should_not_create_a_mailbox() {
        // Given
        let root = temp_root("wake-unregistered");
        let (_, clock) = test_wall_clock();
        let store = FsMailboxStore::with_clock(&root, DEFAULT_MAILBOX_RETENTION, clock);
        let mailbox = DeviceKey::from_seed([2; 32]).public();

        // When
        store
            .set_wake_url(mailbox, Some(WakeUrl::new("https://a.example/1").unwrap()))
            .await
            .unwrap();

        // Then
        assert!(!store.is_registered(mailbox).await.unwrap());
        assert_eq!(store.wake_url(mailbox).await.unwrap(), None);
        std::fs::remove_dir_all(&root).ok();
    }
}
