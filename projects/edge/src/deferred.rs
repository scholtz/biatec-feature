//! A cache that is written in the background.
//!
//! The store writes while requests and the stream of the upstream wait for it. A
//! cache across the network must not hold them up, so a thread does the writing
//! and repeats it until it works.

use std::collections::{BTreeMap, HashSet};
use std::io::{ErrorKind, Result};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::cache::Cache;
use crate::store::lock;

/// Between two attempts.
const RETRY: Duration = Duration::from_secs(2);
/// How often it looks for entries that the cache has lost.
const CHECK: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Queue {
    /// To be done before `changes`.
    keep: Option<HashSet<String>>,
    /// The latest of each entry; None removes it.
    changes: BTreeMap<String, Option<Arc<[u8]>>>,
    /// What the cache should have.
    wanted: BTreeMap<String, Arc<[u8]>>,
    closed: bool,
}

impl Queue {
    fn empty(&self) -> bool {
        self.keep.is_none() && self.changes.is_empty()
    }

    /// Whether the entry is to be removed, and perhaps still in the cache.
    fn removes(&self, id: &str) -> bool {
        match self.changes.get(id) {
            Some(change) => change.is_none(),
            None => self.keep.as_ref().is_some_and(|ids| !ids.contains(id)),
        }
    }
}

/// The next thing to do.
enum Step {
    Keep(HashSet<String>),
    Change(String, Option<Arc<[u8]>>),
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    work: Condvar,
}

pub struct Deferred {
    inner: Arc<dyn Cache>,
    shared: Arc<Shared>,
}

impl Deferred {
    pub fn new(inner: Arc<dyn Cache>) -> Self {
        Self::with(inner, RETRY, CHECK)
    }

    fn with(inner: Arc<dyn Cache>, retry: Duration, check: Duration) -> Self {
        let shared = Arc::<Shared>::default();
        let writer = Writer { inner: inner.clone(), shared: shared.clone(), failing: false };
        std::thread::spawn(move || writer.run(retry, check));
        Self { inner, shared }
    }

    fn change(&self, change: impl FnOnce(&mut Queue)) {
        change(&mut lock(&self.shared.queue));
        self.shared.work.notify_all();
    }
}

impl Drop for Deferred {
    fn drop(&mut self) {
        self.change(|queue| queue.closed = true);
    }
}

/// Reads go through, except for what is to be removed. Writes are taken and done
/// later, so they cannot fail here.
impl Cache for Deferred {
    fn ids(&self) -> Result<Vec<String>> {
        let mut ids = self.inner.ids()?;
        let queue = lock(&self.shared.queue);
        ids.retain(|id| !queue.removes(id));
        Ok(ids)
    }

    fn read(&self, id: &str) -> Result<Vec<u8>> {
        let data = self.inner.read(id)?;
        let mut queue = lock(&self.shared.queue);
        if queue.removes(id) {
            return Err(ErrorKind::NotFound.into());
        }
        // Also this has to be there again if the cache loses it.
        queue.wanted.entry(id.into()).or_insert_with(|| data.as_slice().into());
        Ok(data)
    }

    fn write(&self, id: &str, data: &[u8]) -> Result<()> {
        let data: Arc<[u8]> = data.into();
        self.change(|queue| {
            queue.wanted.insert(id.into(), data.clone());
            queue.changes.insert(id.into(), Some(data));
        });
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<()> {
        self.change(|queue| {
            queue.wanted.remove(id);
            queue.changes.insert(id.into(), None);
        });
        Ok(())
    }

    fn keep(&self, ids: &[String]) -> Result<()> {
        let ids: HashSet<String> = ids.iter().cloned().collect();
        self.change(|queue| {
            queue.wanted.retain(|id, _| ids.contains(id));
            queue.changes.retain(|id, _| ids.contains(id));
            queue.keep = Some(ids);
        });
        Ok(())
    }
}

struct Writer {
    inner: Arc<dyn Cache>,
    shared: Arc<Shared>,
    /// So that an outage is reported once.
    failing: bool,
}

impl Writer {
    fn run(mut self, retry: Duration, check: Duration) {
        let shared = self.shared.clone();
        // A time of its own: changes must not put the looking off.
        let mut next = Instant::now() + check;
        loop {
            let left = next.saturating_duration_since(Instant::now());
            let (queue, _) = shared
                .work
                .wait_timeout_while(lock(&shared.queue), left, |q| q.empty() && !q.closed)
                .unwrap_or_else(PoisonError::into_inner);
            if queue.closed && queue.empty() {
                return;
            }
            drop(queue);
            if Instant::now() >= next {
                next = Instant::now() + check;
                self.find_lost();
            }
            if !self.write() {
                let queue = lock(&shared.queue);
                let waited = shared.work.wait_timeout_while(queue, retry, |q| !q.closed);
                if waited.unwrap_or_else(PoisonError::into_inner).0.closed {
                    return;
                }
            }
        }
    }

    /// The cache may have been emptied, for example by a restart without a disk.
    /// Only what is missing is written again: other replicas write here too.
    fn find_lost(&mut self) {
        let found = match self.inner.ids() {
            Ok(ids) => ids.into_iter().collect::<HashSet<_>>(),
            Err(error) => return self.report(&Err(error)),
        };
        let mut queue = lock(&self.shared.queue);
        let lost: Vec<_> = queue
            .wanted
            .iter()
            .filter(|(id, _)| !found.contains(*id))
            .map(|(id, data)| (id.clone(), Some(data.clone())))
            .collect();
        queue.changes.extend(lost);
    }

    /// Returns false if something is left to be tried again. What is not done
    /// stays in the queue, so that readers know of it.
    fn write(&mut self) -> bool {
        loop {
            let step = {
                let queue = lock(&self.shared.queue);
                if let Some(ids) = &queue.keep {
                    Step::Keep(ids.clone())
                } else if let Some((id, data)) = queue.changes.first_key_value() {
                    Step::Change(id.clone(), data.clone())
                } else {
                    return true;
                }
            };
            let result = match &step {
                Step::Keep(ids) => self.inner.keep(&ids.iter().cloned().collect::<Vec<_>>()),
                Step::Change(id, Some(data)) => self.inner.write(id, data),
                Step::Change(id, None) => self.inner.remove(id),
            };
            self.report(&result);
            if result.is_err() {
                return false;
            }
            // Done, unless something newer has come in the meantime.
            let mut queue = lock(&self.shared.queue);
            match step {
                Step::Keep(ids) if queue.keep.as_ref() == Some(&ids) => queue.keep = None,
                Step::Change(id, data) if queue.changes.get(&id) == Some(&data) => {
                    queue.changes.remove(&id);
                }
                _ => {}
            }
        }
    }

    fn report(&mut self, result: &Result<()>) {
        match result {
            Err(error) if !self.failing => {
                warn!(%error, "the cache cannot be written, trying again");
                self.failing = true;
            }
            Ok(()) if self.failing => {
                info!("the cache can be written again");
                self.failing = false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::cache::tests::Memory;

    const SOON: Duration = Duration::from_millis(10);
    const NEVER: Duration = Duration::from_secs(3600);

    fn deferred(memory: &Memory, check: Duration) -> Deferred {
        Deferred::with(Arc::new(memory.clone()), SOON, check)
    }

    fn until(memory: &Memory, expected: &[(&str, &str)]) {
        let expected: BTreeMap<String, Vec<u8>> =
            expected.iter().map(|(id, data)| ((*id).into(), data.as_bytes().into())).collect();
        let start = Instant::now();
        while *memory.entries.lock().unwrap() != expected {
            let found = memory.entries.lock().unwrap().clone();
            assert!(start.elapsed() < Duration::from_secs(10), "{found:?}");
            std::thread::sleep(SOON);
        }
    }

    #[test]
    fn writes_arrive_and_reads_pass_through() {
        let memory = Memory::default();
        let cache = deferred(&memory, NEVER);
        cache.write("a", b"1").unwrap();
        cache.write("b", b"2").unwrap();
        until(&memory, &[("a", "1"), ("b", "2")]);
        assert_eq!(cache.ids().unwrap(), ["a", "b"]);
        assert_eq!(cache.read("a").unwrap(), b"1");
        cache.remove("a").unwrap();
        until(&memory, &[("b", "2")]);
        cache.keep(&[]).unwrap();
        until(&memory, &[]);
    }

    #[test]
    fn nobody_waits_for_an_outage_and_nothing_is_lost_in_it() {
        let memory = Memory::default();
        memory.entries.lock().unwrap().insert("old".into(), b"0".into());
        memory.down.store(true, Ordering::Relaxed);
        let cache = deferred(&memory, NEVER);
        cache.write("a", b"1").unwrap();
        cache.write("b", b"1").unwrap();
        cache.keep(&["a".into(), "b".into()]).unwrap();
        cache.write("a", b"2").unwrap();
        // A project that came after the list of the projects.
        cache.write("c", b"1").unwrap();
        cache.remove("b").unwrap();
        std::thread::sleep(SOON * 5);
        cache.ids().unwrap_err();
        memory.down.store(false, Ordering::Relaxed);
        until(&memory, &[("a", "2"), ("c", "1")]);
    }

    #[test]
    fn what_is_to_be_removed_is_not_read() {
        let memory = Memory::default();
        for id in ["a", "b", "c"] {
            memory.entries.lock().unwrap().insert(id.into(), b"1".into());
        }
        memory.full.store(true, Ordering::Relaxed);
        let cache = deferred(&memory, SOON);
        // A write that cannot be done holds up the removals.
        cache.write("a", b"2").unwrap();
        cache.remove("b").unwrap();
        cache.keep(&["a".into(), "b".into()]).unwrap();
        assert_eq!(cache.ids().unwrap(), ["a"]);
        for gone in ["b", "c"] {
            assert_eq!(cache.read(gone).unwrap_err().kind(), ErrorKind::NotFound);
        }
        memory.full.store(false, Ordering::Relaxed);
        until(&memory, &[("a", "2")]);
        // Nothing of it comes back when the cache is looked through.
        std::thread::sleep(SOON * 5);
        until(&memory, &[("a", "2")]);
    }

    #[test]
    fn a_full_cache_is_tried_again() {
        let memory = Memory::default();
        memory.full.store(true, Ordering::Relaxed);
        let cache = deferred(&memory, NEVER);
        cache.write("a", b"1").unwrap();
        std::thread::sleep(SOON * 5);
        cache.write("a", b"2").unwrap();
        memory.full.store(false, Ordering::Relaxed);
        until(&memory, &[("a", "2")]);
    }

    #[test]
    fn what_the_cache_has_lost_is_written_again() {
        let memory = Memory::default();
        memory.entries.lock().unwrap().insert("read".into(), b"1".into());
        let cache = deferred(&memory, SOON);
        cache.read("read").unwrap();
        cache.write("written", b"2").unwrap();
        until(&memory, &[("read", "1"), ("written", "2")]);
        memory.entries.lock().unwrap().clear();
        until(&memory, &[("read", "1"), ("written", "2")]);
        // What another replica wrote stays.
        memory.entries.lock().unwrap().insert("written".into(), b"3".into());
        std::thread::sleep(SOON * 5);
        until(&memory, &[("read", "1"), ("written", "3")]);
        // Also the looking survives an outage.
        memory.down.store(true, Ordering::Relaxed);
        std::thread::sleep(SOON * 5);
        memory.entries.lock().unwrap().clear();
        memory.down.store(false, Ordering::Relaxed);
        until(&memory, &[("read", "1"), ("written", "2")]);
    }

    #[test]
    fn the_thread_ends_with_the_cache() {
        for down in [false, true] {
            let memory = Memory::default();
            memory.down.store(down, Ordering::Relaxed);
            let cache = deferred(&memory, NEVER);
            cache.write("a", b"1").unwrap();
            let shared = Arc::downgrade(&cache.shared);
            drop(cache);
            let start = Instant::now();
            while shared.strong_count() > 0 {
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(SOON);
            }
        }
    }
}
