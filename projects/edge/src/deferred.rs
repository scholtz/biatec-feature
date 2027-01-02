//! A cache that replicas share, written in the background.
//!
//! Replicas that are behind must not undo what others wrote. So it is not written
//! change by change. A replica that knows from its upstream which projects exist
//! makes the cache equal to what it has of them, and any other one leaves it
//! alone. Of a project that it has refused, it leaves the entry. Nothing waits in a queue that
//! could be out of date when a cache comes back: what is written is always what
//! the store has at that moment.
//!
//! The store changes while requests and the stream of the upstream wait for it. A
//! cache across the network must not hold them up, so a thread does the writing.

use std::collections::{HashMap, HashSet};
use std::io::Result;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use biatec_proto::sync::Snapshot;
use prost::Message;
use tracing::{info, warn};

use crate::cache::{Cache, Mirror};
use crate::store::lock;

/// Between two attempts.
const RETRY: Duration = Duration::from_secs(2);
/// How often everything is read and compared.
const CHECK: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Wanted {
    /// None while this replica cannot tell what the cache should have.
    state: Option<Arc<Mirror>>,
    /// The refused projects that were reported last.
    refused: Vec<String>,
    /// Grows with each change of `state`.
    generation: u64,
    /// The last generation that the cache is equal to.
    done: u64,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    wanted: Mutex<Wanted>,
    changed: Condvar,
}

pub struct Deferred {
    inner: Arc<dyn Cache>,
    shared: Arc<Shared>,
}

impl Deferred {
    pub fn new(inner: Arc<dyn Cache>) -> Self {
        Self::with(inner, RETRY, CHECK)
    }

    pub(crate) fn with(inner: Arc<dyn Cache>, retry: Duration, check: Duration) -> Self {
        let shared = Arc::<Shared>::default();
        let writer = Writer {
            inner: inner.clone(),
            shared: shared.clone(),
            verified: HashMap::new(),
            thorough: false,
            failing: false,
        };
        std::thread::spawn(move || writer.run(retry, check));
        Self { inner, shared }
    }
}

impl Drop for Deferred {
    fn drop(&mut self) {
        lock(&self.shared.wanted).closed = true;
        self.shared.changed.notify_all();
    }
}

fn same(a: Option<&Mirror>, b: Option<&Mirror>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            let (x, y) = (&a.entries, &b.entries);
            a.listed == b.listed
                && x.len() == y.len()
                && x.iter().zip(y).all(|(x, y)| x.0 == y.0 && Arc::ptr_eq(&x.1, &y.1))
        }
        _ => false,
    }
}

impl Cache for Deferred {
    fn ids(&self) -> Result<Vec<String>> {
        self.inner.ids()
    }

    fn read(&self, id: &str) -> Result<Vec<u8>> {
        self.inner.read(id)
    }

    // Single changes are not written: `mirror` has them.
    fn write(&self, _: &str, _: &[u8]) -> Result<()> {
        Ok(())
    }

    fn remove(&self, _: &str) -> Result<()> {
        Ok(())
    }

    fn keep(&self, _: &[String]) -> Result<()> {
        Ok(())
    }

    fn mirror(&self, state: Option<Mirror>) {
        let mut wanted = lock(&self.shared.wanted);
        if let Some(state) = &state
            && state.refused != wanted.refused
        {
            if state.refused.is_empty() {
                info!("no project is refused, all are written to the cache again");
            } else {
                warn!(
                    projects = ?state.refused,
                    "the cache keeps the old entries of refused projects"
                );
            }
            wanted.refused.clone_from(&state.refused);
        }
        if same(wanted.state.as_deref(), state.as_ref()) {
            return;
        }
        wanted.state = state.map(Arc::new);
        wanted.generation += 1;
        self.shared.changed.notify_all();
    }

    fn flush(&self, within: Duration) -> bool {
        let wanted = lock(&self.shared.wanted);
        let waited =
            self.shared.changed.wait_timeout_while(wanted, within, |w| w.done != w.generation);
        !waited.unwrap_or_else(PoisonError::into_inner).1.timed_out()
    }
}

struct Writer {
    inner: Arc<dyn Cache>,
    shared: Arc<Shared>,
    /// Entries that were found or put there since the last full comparison.
    verified: HashMap<String, Arc<Snapshot>>,
    /// Compare the contents, not only their hashes, until that is done once.
    thorough: bool,
    /// So that an outage is reported once.
    failing: bool,
}

impl Writer {
    fn run(mut self, retry: Duration, check: Duration) {
        let shared = self.shared.clone();
        // A time of its own: changes must not put the comparison off.
        let mut next = Instant::now() + check;
        // None: there is something to do, also without a change.
        let mut seen = Some(0);
        loop {
            let left = next.saturating_duration_since(Instant::now());
            let (wanted, _) = shared
                .changed
                .wait_timeout_while(lock(&shared.wanted), left, |w| {
                    seen == Some(w.generation) && !w.closed
                })
                .unwrap_or_else(PoisonError::into_inner);
            if wanted.closed {
                return;
            }
            let (generation, state) = (wanted.generation, wanted.state.clone());
            drop(wanted);
            if Instant::now() >= next {
                next = Instant::now() + check;
                self.verified.clear();
                self.thorough = true;
            }
            let result = match &state {
                Some(state) => {
                    let result = self.reconcile(state, generation);
                    self.report(&result);
                    if let Ok(true) = result {
                        self.thorough = false;
                    }
                    result
                }
                // What others write in the meantime is not known here.
                None => {
                    self.verified.clear();
                    Ok(true)
                }
            };
            match result {
                Ok(true) => {
                    seen = Some(generation);
                    lock(&shared.wanted).done = generation;
                    shared.changed.notify_all();
                }
                // Something newer has come: start again with that.
                Ok(false) => seen = None,
                Err(_) => {
                    seen = None;
                    let wanted = lock(&shared.wanted);
                    let waited = shared.changed.wait_timeout_while(wanted, retry, |w| !w.closed);
                    drop(waited.unwrap_or_else(PoisonError::into_inner));
                }
            }
        }
    }

    fn superseded(&self, generation: u64) -> bool {
        lock(&self.shared.wanted).generation != generation
    }

    /// Makes the cache what `state` says. Returns false if that is no longer what
    /// it should have.
    fn reconcile(&mut self, state: &Mirror, generation: u64) -> Result<bool> {
        let found: HashSet<String> = self.inner.ids()?.into_iter().collect();
        for (id, snapshot) in &state.entries {
            let known = self.verified.get(id).is_some_and(|v| Arc::ptr_eq(v, snapshot));
            if known && found.contains(id) {
                continue;
            }
            let data = snapshot.encode_to_vec();
            let there = found.contains(id)
                && if self.thorough {
                    self.inner.has_exactly(id, &data)?
                } else {
                    self.inner.holds(id, &data)?
                };
            // Asked just before writing: the state may have changed or become uncertain.
            if self.superseded(generation) {
                return Ok(false);
            }
            if !there {
                self.inner.write(id, &data)?;
            }
            self.verified.insert(id.clone(), snapshot.clone());
        }
        let mut wanted: HashSet<&String> = state.entries.iter().map(|(id, _)| id).collect();
        wanted.extend(&state.listed);
        for id in found.iter().filter(|id| !wanted.contains(id)) {
            if self.superseded(generation) {
                return Ok(false);
            }
            self.inner.remove(id)?;
        }
        Ok(true)
    }

    fn report<T>(&mut self, result: &Result<T>) {
        match result {
            Err(error) if !self.failing => {
                warn!(%error, "the cache cannot be written, trying again");
                self.failing = true;
            }
            Ok(_) if self.failing => {
                info!("the cache can be written again");
                self.failing = false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::cache::tests::Memory;
    use crate::store::tests::{FLAGS, snapshot};
    use crate::store::{Store, Trust};

    const SOON: Duration = Duration::from_millis(10);
    const NEVER: Duration = Duration::from_secs(3600);
    const LONG: Duration = Duration::from_secs(10);

    /// A replica whose cache is shared with others.
    fn replica(memory: &Memory, check: Duration) -> Store {
        let cache = Deferred::with(Arc::new(memory.clone()), SOON, check);
        Store::new(Some(Box::new(cache)), Trust::default())
    }

    /// What an upstream does: sends the projects, then says which exist.
    fn follow(store: &Store, projects: &[(&str, u64)]) {
        for (project, revision) in projects {
            store.install(snapshot(project, *revision, FLAGS), true).unwrap();
        }
        let names: Vec<String> = projects.iter().map(|(p, _)| (*p).into()).collect();
        store.retain_from(&names, true).unwrap();
    }

    fn revisions(memory: &Memory) -> BTreeMap<String, u64> {
        let entries = memory.entries.lock().unwrap();
        // What is no snapshot shows up as a project without a name.
        let decode = |data: &Vec<u8>| Snapshot::decode(data.as_slice()).unwrap_or_default();
        entries.values().map(decode).map(|s| (s.project, s.revision)).collect()
    }

    fn until(memory: &Memory, expected: &[(&str, u64)]) {
        let expected: BTreeMap<String, u64> =
            expected.iter().map(|(p, r)| ((*p).into(), *r)).collect();
        let start = Instant::now();
        while revisions(memory) != expected {
            assert!(start.elapsed() < LONG, "{:?}", revisions(memory));
            std::thread::sleep(SOON);
        }
    }

    /// A state of one project, as the store would give it.
    fn only(id: &str, revision: u64) -> Option<Mirror> {
        Some(Mirror {
            entries: vec![(id.into(), Arc::new(snapshot("a", revision, FLAGS)))],
            listed: [id.into()].into(),
            refused: vec![],
        })
    }

    /// Answers `holds` with its hash intact, whatever the content is.
    struct Trusting(Memory);

    impl Cache for Trusting {
        fn ids(&self) -> Result<Vec<String>> {
            self.0.ids()
        }

        fn read(&self, id: &str) -> Result<Vec<u8>> {
            self.0.read(id)
        }

        fn write(&self, id: &str, data: &[u8]) -> Result<()> {
            self.0.write(id, data)
        }

        fn remove(&self, id: &str) -> Result<()> {
            self.0.remove(id)
        }

        fn holds(&self, _: &str, _: &[u8]) -> Result<bool> {
            Ok(true)
        }
    }

    #[test]
    fn damaged_content_under_an_intact_hash_is_repaired() {
        let memory = Memory::default();
        memory.entries.lock().unwrap().insert("1".into(), b"damaged".into());
        let cache = Deferred::with(Arc::new(Trusting(memory.clone())), SOON, SOON * 5);
        cache.mirror(only("1", 1));
        until(&memory, &[("a", 1)]);
    }

    #[test]
    fn a_refused_project_keeps_its_entry_and_the_others_are_written() {
        let memory = Memory::default();
        let store = replica(&memory, SOON);
        follow(&store, &[("a", 1), ("b", 1), ("c", 1)]);
        until(&memory, &[("a", 1), ("b", 1), ("c", 1)]);
        store.install(snapshot("b", 2, "{"), true).unwrap_err();
        store.install(snapshot("a", 2, FLAGS), true).unwrap();
        // "c" is removed.
        store.retain_from(&["a".into(), "b".into()], true).unwrap();
        until(&memory, &[("a", 2), ("b", 1)]);
        // What another replica, which accepts it, writes there stays.
        let other = replica(&memory, SOON);
        follow(&other, &[("a", 2), ("b", 2)]);
        until(&memory, &[("a", 2), ("b", 2)]);
        other.disconnected();
        settle();
        until(&memory, &[("a", 2), ("b", 2)]);
        // A new project that is refused is no reason to stop either.
        store.install(snapshot("new", 1, "{"), true).unwrap_err();
        store.install(snapshot("a", 3, FLAGS), true).unwrap();
        until(&memory, &[("a", 3), ("b", 2)]);
        store.install(snapshot("b", 3, FLAGS), true).unwrap();
        until(&memory, &[("a", 3), ("b", 3)]);
    }

    #[test]
    fn a_parent_that_may_be_out_of_date_writes_nothing() {
        let memory = Memory::default();
        let store = replica(&memory, SOON);
        store.install(snapshot("a", 1, FLAGS), true).unwrap();
        store.retain_from(&["a".into()], false).unwrap();
        settle();
        until(&memory, &[]);
    }

    fn settle() {
        std::thread::sleep(SOON * 10);
    }

    #[test]
    fn the_cache_becomes_equal_to_a_complete_state_only() {
        let memory = Memory::default();
        memory.entries.lock().unwrap().insert("stale".into(), b"x".into());
        let store = replica(&memory, NEVER);
        store.install(snapshot("a", 1, FLAGS), true).unwrap();
        settle();
        assert_eq!(memory.entries.lock().unwrap().len(), 1, "the list of projects is missing");
        follow(&store, &[("a", 1), ("b", 1)]);
        assert!(store.flush_cache(LONG));
        until(&memory, &[("a", 1), ("b", 1)]);
        follow(&store, &[("a", 2)]);
        until(&memory, &[("a", 2)]);
    }

    #[test]
    fn a_replica_that_is_behind_changes_nothing() {
        let memory = Memory::default();
        let behind = replica(&memory, SOON);
        follow(&behind, &[("a", 1), ("removed", 1)]);
        until(&memory, &[("a", 1), ("removed", 1)]);
        // It loses the upstream. The others go on.
        behind.disconnected();
        let current = replica(&memory, SOON);
        follow(&current, &[("a", 2)]);
        until(&memory, &[("a", 2)]);
        settle();
        until(&memory, &[("a", 2)]);
        // A cache that was emptied is filled by the current one only.
        current.disconnected();
        memory.entries.lock().unwrap().clear();
        settle();
        until(&memory, &[]);
        follow(&current, &[("a", 2)]);
        until(&memory, &[("a", 2)]);
    }

    #[test]
    fn wrong_entries_are_repaired_also_when_their_names_are_right() {
        let memory = Memory::default();
        let store = replica(&memory, SOON);
        follow(&store, &[("a", 2)]);
        until(&memory, &[("a", 2)]);
        let old = snapshot("a", 1, FLAGS).encode_to_vec();
        for data in memory.entries.lock().unwrap().values_mut() {
            data.clone_from(&old);
        }
        until(&memory, &[("a", 2)]);
        memory.entries.lock().unwrap().insert("extra".into(), old.clone());
        until(&memory, &[("a", 2)]);
    }

    #[test]
    fn what_was_not_written_in_an_outage_is_not_written_when_it_is_old() {
        let memory = Memory::default();
        memory.down.store(true, Ordering::Relaxed);
        let store = replica(&memory, SOON);
        follow(&store, &[("a", 1)]);
        settle();
        store.disconnected();
        memory.down.store(false, Ordering::Relaxed);
        memory
            .entries
            .lock()
            .unwrap()
            .insert("of others".into(), snapshot("b", 7, FLAGS).encode_to_vec());
        settle();
        until(&memory, &[("b", 7)]);
    }

    #[test]
    fn an_outage_or_a_full_cache_is_waited_out() {
        for full in [false, true] {
            let memory = Memory::default();
            let broken = if full { &memory.full } else { &memory.down };
            broken.store(true, Ordering::Relaxed);
            let cache = Arc::new(Deferred::with(Arc::new(memory.clone()), SOON, NEVER));
            cache.mirror(only("1", 1));
            assert!(!cache.flush(SOON * 10), "nothing can be written");
            cache.mirror(only("1", 2));
            broken.store(false, Ordering::Relaxed);
            assert!(cache.flush(LONG));
            assert_eq!(revisions(&memory), BTreeMap::from([("a".into(), 2)]));
        }
    }

    #[test]
    fn a_state_without_projects_empties_nothing() {
        let memory = Memory::default();
        memory.entries.lock().unwrap().insert("1".into(), snapshot("a", 1, FLAGS).encode_to_vec());
        let store = replica(&memory, SOON);
        store.retain_from(&[], true).unwrap();
        settle();
        until(&memory, &[("a", 1)]);
    }

    #[test]
    fn reads_pass_through_and_single_changes_are_ignored() {
        let memory = Memory::default();
        memory.entries.lock().unwrap().insert("a".into(), b"1".into());
        let cache = Deferred::with(Arc::new(memory.clone()), SOON, NEVER);
        cache.write("b", b"2").unwrap();
        cache.remove("a").unwrap();
        cache.keep(&[]).unwrap();
        assert_eq!(cache.ids().unwrap(), ["a"]);
        assert_eq!(cache.read("a").unwrap(), b"1");
        assert!(cache.flush(LONG), "nothing was asked for");
    }

    #[test]
    fn the_thread_ends_with_the_cache() {
        for down in [false, true] {
            let memory = Memory::default();
            memory.down.store(down, Ordering::Relaxed);
            let cache = Deferred::with(Arc::new(memory), SOON, NEVER);
            cache.mirror(only("1", 1));
            let shared = Arc::downgrade(&cache.shared);
            drop(cache);
            let start = Instant::now();
            while shared.strong_count() > 0 {
                assert!(start.elapsed() < LONG);
                std::thread::sleep(SOON);
            }
        }
    }
}
