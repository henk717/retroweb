//! Bounded write-behind for HTTP response caches. Network-drive writes and
//! hashing run on separate runtimes, not on request executors. Keys are sharded
//! to three workers so unrelated responses can be persisted concurrently.
use std::{collections::HashMap, future::Future, path::{Path, PathBuf}, pin::Pin,
    sync::{Arc, Mutex, OnceLock, Weak, atomic::{AtomicU64, AtomicUsize, Ordering}},
    hash::{Hash, Hasher}, time::Duration};
use tokio::sync::{mpsc, Notify, Semaphore};

const WRITERS: usize = 3;
const QUEUE_PER_WRITER: usize = 96;
const MAX_PENDING_KIB: usize = 128 * 1024;
type Task = Pin<Box<dyn Future<Output=()> + Send>>;
enum Job { Write(Task), Barrier(tokio::sync::oneshot::Sender<()>) }

#[derive(Default)]
struct KeyState {
    revision: AtomicU64,
    pending: AtomicUsize,
    authoritative_pending: AtomicUsize,
    lock: tokio::sync::Mutex<()>,
    notify: Notify,
}
struct Pending(Arc<KeyState>, bool);
impl Drop for Pending {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(1, Ordering::AcqRel);
        if self.1 { self.0.authoritative_pending.fetch_sub(1, Ordering::AcqRel); }
        self.0.notify.notify_waiters();
    }
}

pub(crate) struct CacheWrites {
    workers: OnceLock<Vec<mpsc::Sender<Job>>>,
    memory: Arc<Semaphore>,
    keys: Mutex<HashMap<PathBuf, Weak<KeyState>>>,
    reads: Arc<Semaphore>,
}
impl Default for CacheWrites {
    fn default() -> Self {
        Self { workers: OnceLock::new(), memory: Arc::new(Semaphore::new(MAX_PENDING_KIB)),
            keys: Mutex::new(HashMap::new()), reads: Arc::new(Semaphore::new(8)) }
    }
}
impl CacheWrites {
    fn workers(&self) -> &[mpsc::Sender<Job>] {
        self.workers.get_or_init(|| (0..WRITERS).map(|id| {
            let (tx, mut rx) = mpsc::channel(QUEUE_PER_WRITER);
            let _ = std::thread::Builder::new().name(format!("retroweb-cache-writer-{id}")).spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(2).build() else { return; };
                runtime.block_on(async move {
                    while let Some(job) = rx.recv().await {
                        match job {
                            Job::Write(task) => task.await,
                            Job::Barrier(done) => { let _ = done.send(()); }
                        }
                    }
                });
            });
            tx
        }).collect())
    }
    fn key(&self, path: &Path) -> Arc<KeyState> {
        let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(key) = keys.get(path).and_then(Weak::upgrade) { return key; }
        if keys.len() > 2048 { keys.retain(|_, v| v.strong_count() > 0); }
        let key = Arc::new(KeyState::default());
        keys.insert(path.to_owned(), Arc::downgrade(&key));
        key
    }
    /// A busy or unavailable drive must not backpressure network responses.
    /// The caller clones the body only after both queue and memory admission.
    pub fn submit<F, Fut>(&self, path: &Path, bytes: usize, build: F) -> bool
    where F: FnOnce() -> Fut, Fut: Future<Output=()> + Send + 'static {
        self.submit_inner(path, bytes, true, build)
    }
    /// A legacy cache promotion is only a fill, never a refresh. It must not
    /// supersede a queued live response or privacy invalidation.
    pub fn submit_if_missing<F, Fut>(&self, path: &Path, bytes: usize, build: F) -> bool
    where F: FnOnce() -> Fut, Fut: Future<Output=()> + Send + 'static {
        self.submit_inner(path, bytes, false, build)
    }
    fn submit_inner<F, Fut>(&self, path: &Path, bytes: usize, supersede: bool, build: F) -> bool
    where F: FnOnce() -> Fut, Fut: Future<Output=()> + Send + 'static {
        let kib = bytes.saturating_add(1023).checked_div(1024).unwrap_or(0).max(1);
        let Ok(kib) = u32::try_from(kib) else { return false; };
        let Ok(memory) = self.memory.clone().try_acquire_many_owned(kib) else { return false; };
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut hash);
        let sender = &self.workers()[hash.finish() as usize % WRITERS];
        let Ok(slot) = sender.try_reserve() else { return false; };
        let key = self.key(path);
        let revision = if supersede {
            key.revision.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
        } else {
            if key.pending.load(Ordering::Acquire) != 0 { return false; }
            key.revision.load(Ordering::Acquire)
        };
        let path = path.to_owned();
        key.pending.fetch_add(1, Ordering::AcqRel);
        if supersede { key.authoritative_pending.fetch_add(1, Ordering::AcqRel); }
        let pending = Pending(key.clone(), supersede);
        let future = build();
        slot.send(Job::Write(Box::pin(async move {
            let (_pending, _memory) = (pending, memory);
            let _guard = key.lock.lock().await;
            if key.revision.load(Ordering::Acquire) == revision &&
                (supersede || matches!(tokio::fs::try_exists(path).await, Ok(false))) {
                future.await;
            }
        })));
        true
    }
    /// Privacy invalidations supersede older queued writes. If the bounded
    /// queue is full, wait only for an active write to this exact key, never
    /// for the entire cache. Dropping an invalidation would be unsafe.
    pub async fn invalidate<F: Future<Output=()>>(&self, path: &Path, future: F) {
        let key = self.key(path);
        key.revision.fetch_add(1, Ordering::AcqRel);
        key.pending.fetch_add(1, Ordering::AcqRel);
        key.authoritative_pending.fetch_add(1, Ordering::AcqRel);
        let _pending = Pending(key.clone(), true);
        let _guard = key.lock.lock().await;
        future.await;
    }
    /// Fallback readers may briefly wait for their own recently queued entry,
    /// not for all the images being written to disk. A legacy fill isn't an
    /// authoritative refresh: its old immutable copy is still readable while
    /// it is being promoted, even when the new-key write is slow.
    pub async fn wait_key(&self, path: &Path) -> bool {
        let key = self.key(path);
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let notified = key.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if key.authoritative_pending.load(Ordering::Acquire) == 0 { break; }
                notified.await;
            }
        }).await.is_ok()
    }
    /// Keep a stuck disk read's permit until the OS completes it. Timeouts
    /// don't manufacture an unbounded number of blocked read tasks.
    pub async fn read<T: Send + 'static>(&self, future: impl Future<Output=Option<T>> + Send + 'static) -> Option<T> {
        let permit = self.reads.clone().try_acquire_owned().ok()?;
        let task = tokio::spawn(async move { let _permit = permit; future.await });
        tokio::time::timeout(Duration::from_secs(2), task).await.ok()?.ok()?
    }
    /// ProtoWeb is higher in the pipeline than Wayback. Admission pressure
    /// is not a cache miss: permit a short, fair wait for a read slot rather
    /// than silently choosing a different archive for concurrent assets.
    /// A stalled share still has at most eight outstanding disk reads.
    pub async fn read_wait<T: Send + 'static>(&self, future: impl Future<Output=Option<T>> + Send + 'static) -> Option<T> {
        let permit=tokio::time::timeout(Duration::from_secs(2),self.reads.clone().acquire_owned()).await.ok()?.ok()?;
        let task=tokio::spawn(async move {let _permit=permit;future.await});
        tokio::time::timeout(Duration::from_secs(2),task).await.ok()?.ok()?
    }
    pub async fn flush(&self, timeout: Duration) -> bool {
        let Some(workers) = self.workers.get() else { return true; };
        tokio::time::timeout(timeout, async {
            let mut done = Vec::new();
            for worker in workers {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if worker.send(Job::Barrier(tx)).await.is_err() { return false; }
                done.push(rx);
            }
            for rx in done { if rx.await.is_err() { return false; } }
            true
        }).await.unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn legacy_fill_does_not_supersede_live_update_or_invalidation() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-cache-fill-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let path = dir.join("entry");
        let cache = CacheWrites::default();
        assert!(cache.submit_if_missing(&path, 3, || {
            let path = path.clone();
            async move { tokio::fs::write(path, b"old").await.unwrap(); }
        }));
        assert!(cache.submit(&path, 3, || {
            let path = path.clone();
            async move { tokio::fs::write(path, b"new").await.unwrap(); }
        }));
        assert!(cache.flush(Duration::from_secs(5)).await);
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"new");
        assert!(cache.submit_if_missing(&path, 3, || {
            let path = path.clone();
            async move { tokio::fs::write(path, b"old").await.unwrap(); }
        }));
        assert!(cache.flush(Duration::from_secs(5)).await);
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"new");
        cache.invalidate(&path, async { tokio::fs::write(&path, b"null").await.unwrap(); }).await;
        assert!(cache.submit_if_missing(&path, 3, || {
            let path = path.clone();
            async move { tokio::fs::write(path, b"old").await.unwrap(); }
        }));
        assert!(cache.flush(Duration::from_secs(5)).await);
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"null");
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn reader_does_not_wait_for_legacy_fill() {
        let path = std::env::temp_dir().join(format!(
            "retroweb-cache-fill-read-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let cache=CacheWrites::default();
        let (release, gate)=tokio::sync::oneshot::channel::<()>();
        assert!(cache.submit_if_missing(&path, 1, || async move { let _=gate.await; }));
        assert!(tokio::time::timeout(Duration::from_millis(100),cache.wait_key(&path)).await.unwrap());
        release.send(()).unwrap();
        assert!(cache.flush(Duration::from_secs(5)).await);
    }

    #[tokio::test]
    async fn preferred_cache_read_waits_for_a_slot_without_unbounded_disk_io() {
        let cache=CacheWrites::default();
        let all=cache.reads.clone().acquire_many_owned(8).await.unwrap();
        assert_eq!(cache.read(async {Some(1)}).await,None);
        let (value,())=tokio::join!(cache.read_wait(async {Some(42)}),async move {
            tokio::time::sleep(Duration::from_millis(100)).await;drop(all);
        });
        assert_eq!(value,Some(42));
    }
}
