//! When the cache is read: before the edge asks anybody else, and again after a
//! cache that failed.

use std::sync::Arc;
use std::time::Duration;

use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{sleep, timeout};
use tracing::warn;

use crate::store::Store;

/// How long the start waits for the cache.
const PATIENCE: Duration = Duration::from_secs(5);
/// Before the next attempt; twice as long after each one, up to `LONGEST`.
const FIRST: Duration = Duration::from_secs(2);
const LONGEST: Duration = Duration::from_secs(30);

/// The first reading of the cache.
pub enum Restoring {
    /// Whether everything could be read.
    Done(bool),
    /// It is slow, and goes on. What comes first wins.
    Still(JoinHandle<bool>),
}

pub async fn start(store: Arc<Store>) -> Restoring {
    start_within(store, PATIENCE).await
}

async fn start_within(store: Arc<Store>, patience: Duration) -> Restoring {
    let mut reading = spawn_blocking(move || store.restore());
    match timeout(patience, &mut reading).await {
        Ok(complete) => Restoring::Done(complete.unwrap_or(false)),
        Err(_) => {
            warn!("the cache is slow, going on without waiting for it");
            Restoring::Still(reading)
        }
    }
}

/// Reads the cache again, as long as that can help.
pub async fn retry(store: Arc<Store>, first: Restoring) {
    retry_after(store, first, FIRST).await;
}

async fn retry_after(store: Arc<Store>, first: Restoring, mut delay: Duration) {
    let mut complete = match first {
        Restoring::Done(complete) => complete,
        Restoring::Still(reading) => reading.await.unwrap_or(false),
    };
    // An edge without flags also looks whether another replica has written some.
    while store.has_cache() && !store.state().is_complete() && !(complete && store.is_ready()) {
        sleep(delay).await;
        delay = (delay * 2).min(LONGEST);
        let store = store.clone();
        complete = spawn_blocking(move || store.restore()).await.unwrap_or(false);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::cache::tests::Memory;
    use crate::store::Trust;
    use crate::store::tests::{FLAGS, snapshot};

    const SOON: Duration = Duration::from_millis(5);

    fn store(cache: &Memory) -> Arc<Store> {
        Arc::new(Store::new(Some(Box::new(cache.clone())), Trust::default()))
    }

    fn filled() -> Memory {
        let cache = Memory::default();
        store(&cache).install(snapshot("a", 1, FLAGS), true).unwrap();
        cache
    }

    #[tokio::test]
    async fn a_cache_that_answers_is_read_at_the_start() {
        let store = store(&filled());
        let first = start(store.clone()).await;
        assert!(matches!(first, Restoring::Done(true)) && store.is_ready());
        retry(store, first).await;
    }

    #[tokio::test]
    async fn a_cache_that_comes_back_is_read_again() {
        let cache = filled();
        cache.down.store(true, Ordering::Relaxed);
        let store = store(&cache);
        let first = start(store.clone()).await;
        assert!(matches!(first, Restoring::Done(false)) && !store.is_ready());
        let retrying = tokio::spawn(retry_after(store.clone(), first, SOON));
        sleep(SOON * 5).await;
        assert!(!retrying.is_finished() && !store.is_ready());
        cache.down.store(false, Ordering::Relaxed);
        timeout(Duration::from_secs(10), retrying).await.unwrap().unwrap();
        assert!(store.is_ready());
    }

    #[tokio::test]
    async fn an_empty_cache_is_read_until_the_upstream_has_answered() {
        let store = store(&Memory::default());
        let first = start(store.clone()).await;
        let retrying = tokio::spawn(retry_after(store.clone(), first, SOON));
        sleep(SOON * 5).await;
        assert!(!retrying.is_finished());
        store.retain(&[]).unwrap();
        timeout(Duration::from_secs(10), retrying).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn the_start_does_not_wait_for_a_slow_cache() {
        let cache = filled();
        let store = store(&cache);
        // The reading cannot finish while the entries are held.
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (hold, held) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _entries = cache.entries.lock().unwrap();
            hold.send(()).unwrap();
            let _ = released.recv();
        });
        held.recv().unwrap();
        let first = start_within(store.clone(), SOON).await;
        assert!(matches!(first, Restoring::Still(_)) && !store.is_ready());
        drop(release);
        holder.join().unwrap();
        retry(store.clone(), first).await;
        assert!(store.is_ready());
    }

    #[tokio::test]
    async fn without_a_cache_there_is_nothing_to_repeat() {
        let store = Arc::new(Store::empty());
        retry(store.clone(), start(store).await).await;
    }
}
