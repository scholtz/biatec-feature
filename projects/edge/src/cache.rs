//! Snapshots that survive a restart: in files, or in Redis (`redis_cache.rs`).

use std::collections::BTreeSet;
use std::io::{ErrorKind, Result, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use biatec_proto::sync::Snapshot;

pub type Entries = Vec<(String, Arc<Snapshot>)>;

/// What a replica that is current knows a cache should have.
pub struct Mirror {
    /// Entries with exactly this content.
    pub entries: Entries,
    /// Others that stay as they are: of projects that exist, but that this replica
    /// has no current state of. Every entry that is in neither is removed.
    pub listed: BTreeSet<String>,
    /// Names of the projects whose latest state was refused.
    pub refused: Vec<String>,
}

/// Has one entry for each project. Whoever reads them has to check them.
pub trait Cache: Send + Sync {
    /// Of all entries, also of those that cannot be read.
    fn ids(&self) -> Result<Vec<String>>;

    fn read(&self, id: &str) -> Result<Vec<u8>>;

    /// Replaces the entry, or leaves the old one as it is.
    fn write(&self, id: &str, data: &[u8]) -> Result<()>;

    fn remove(&self, id: &str) -> Result<()>;

    /// Removes every entry that is not named, also when some cannot be removed.
    fn keep(&self, ids: &[String]) -> Result<()> {
        let others = self.ids()?.into_iter().filter(|id| !ids.contains(id));
        others.map(|id| self.remove(&id)).fold(Ok(()), Result::and)
    }

    /// Whether the entry is there with this content, as far as it is cheap to
    /// tell.
    fn holds(&self, id: &str, data: &[u8]) -> Result<bool> {
        self.has_exactly(id, data)
    }

    /// Reads the entry and compares all of it.
    fn has_exactly(&self, id: &str, data: &[u8]) -> Result<bool> {
        match self.read(id) {
            Ok(found) => Ok(found == data),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// For a cache that replicas share: told after every change of the state, with
    /// None while this replica does not know which projects exist.
    fn mirror(&self, _state: Option<Mirror>) {}

    /// Waits until what `mirror` was told is there. False if it gave up.
    fn flush(&self, _within: Duration) -> bool {
        true
    }
}

const EXTENSION: &str = "snap";

/// One file for each entry in `DATA_DIR`.
pub struct Files {
    dir: PathBuf,
}

impl Files {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.{EXTENSION}"))
    }
}

impl Cache for Files {
    fn ids(&self) -> Result<Vec<String>> {
        std::fs::create_dir_all(&self.dir)?;
        let files = std::fs::read_dir(&self.dir)?.flatten().map(|file| file.path());
        let snapshots = files.filter(|path| path.extension().is_some_and(|e| e == EXTENSION));
        let id = |path: PathBuf| Some(path.file_stem()?.to_string_lossy().into_owned());
        Ok(snapshots.filter_map(id).collect())
    }

    fn read(&self, id: &str) -> Result<Vec<u8>> {
        std::fs::read(self.path(id))
    }

    fn write(&self, id: &str, data: &[u8]) -> Result<()> {
        let path = self.path(id);
        let temporary = path.with_extension("tmp");
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(temporary, path)
    }

    fn remove(&self, id: &str) -> Result<()> {
        std::fs::remove_file(self.path(id))
    }
}

#[cfg(test)]
pub mod tests {
    use std::collections::BTreeMap;
    use std::io::{Error, ErrorKind};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A disk that can be full. Clones share the entries, as after a restart.
    #[derive(Clone, Default)]
    pub struct Memory {
        pub entries: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        pub full: Arc<AtomicBool>,
        /// Nothing works, as with a server that is gone.
        pub down: Arc<AtomicBool>,
        /// The entries are listed, but cannot be read.
        pub unreadable: Arc<AtomicBool>,
    }

    impl Memory {
        fn reachable(&self) -> Result<()> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::from(ErrorKind::ConnectionRefused));
            }
            Ok(())
        }
    }

    impl Cache for Memory {
        fn ids(&self) -> Result<Vec<String>> {
            self.reachable()?;
            Ok(self.entries.lock().unwrap().keys().cloned().collect())
        }

        fn read(&self, id: &str) -> Result<Vec<u8>> {
            self.reachable()?;
            if self.unreadable.load(Ordering::Relaxed) {
                return Err(Error::from(ErrorKind::TimedOut));
            }
            self.entries.lock().unwrap().get(id).cloned().ok_or(ErrorKind::NotFound.into())
        }

        fn write(&self, id: &str, data: &[u8]) -> Result<()> {
            self.reachable()?;
            if self.full.load(Ordering::Relaxed) {
                return Err(Error::from(ErrorKind::StorageFull));
            }
            self.entries.lock().unwrap().insert(id.into(), data.into());
            Ok(())
        }

        fn remove(&self, id: &str) -> Result<()> {
            self.reachable()?;
            self.entries.lock().unwrap().remove(id);
            Ok(())
        }
    }

    /// What every cache has to do. `open` gives it again, as after a restart.
    /// The cache is empty at the start.
    pub fn contract(open: &dyn Fn() -> Box<dyn Cache>) {
        let cache = open();
        assert!(cache.ids().unwrap().is_empty());
        assert_eq!(cache.read("a").unwrap_err().kind(), ErrorKind::NotFound);
        cache.write("a", b"1").unwrap();
        cache.write("a", b"2").unwrap();
        // Not text, and larger than one packet.
        let large: Vec<u8> = (0..=255).cycle().take(3 << 20).collect();
        cache.write("b", &large).unwrap();
        cache.write("c", b"").unwrap();
        assert!(cache.holds("a", b"2").unwrap() && cache.holds("c", b"").unwrap());
        assert!(!cache.holds("a", b"1").unwrap() && !cache.holds("d", b"").unwrap());
        assert!(cache.has_exactly("a", b"2").unwrap() && !cache.has_exactly("a", b"1").unwrap());
        assert!(!cache.has_exactly("d", b"").unwrap());

        let cache = open();
        let sorted = |cache: &dyn Cache| {
            let mut ids = cache.ids().unwrap();
            ids.sort();
            ids
        };
        assert_eq!(sorted(&*cache), ["a", "b", "c"]);
        assert_eq!(cache.read("a").unwrap(), b"2");
        assert_eq!(cache.read("b").unwrap(), large);
        assert_eq!(cache.read("c").unwrap(), b"");

        cache.remove("c").unwrap();
        assert_eq!(cache.read("c").unwrap_err().kind(), ErrorKind::NotFound);
        cache.keep(&["a".into(), "unknown".into()]).unwrap();
        assert_eq!(sorted(&*cache), ["a"]);
        cache.keep(&["a".into()]).unwrap();
        cache.keep(&[]).unwrap();
        assert!(open().ids().unwrap().is_empty());
    }

    #[test]
    fn memory_is_a_cache() {
        let memory = Memory::default();
        contract(&|| Box::new(memory.clone()));
    }

    #[test]
    fn files_are_a_cache() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        contract(&|| Box::new(Files::new(dir.clone())));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn files_keep_what_was_written_last() {
        let parent = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        // The directory does not exist yet.
        let dir = parent.join("data");
        let files = Files::new(dir.clone());
        assert!(files.ids().unwrap().is_empty());
        files.write("a", b"1").unwrap();
        files.write("a", b"2").unwrap();
        files.write("b", b"3").unwrap();
        std::fs::write(dir.join("notes.txt"), b"not ours").unwrap();
        // A crash can leave this behind.
        std::fs::write(dir.join("c.tmp"), b"half").unwrap();

        let files = Files::new(dir.clone());
        let mut ids = files.ids().unwrap();
        ids.sort();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(files.read("a").unwrap(), b"2");
        // The old one stays, when the new one cannot be written.
        std::fs::create_dir(dir.join("a.tmp")).unwrap();
        files.write("a", b"4").unwrap_err();
        assert_eq!(files.read("a").unwrap(), b"2");

        files.remove("a").unwrap();
        assert_eq!(files.ids().unwrap(), ["b"]);
        assert!(files.read("a").is_err() && dir.join("notes.txt").exists());
        assert!(Files::new(dir.join("notes.txt")).ids().is_err(), "not a directory");
        std::fs::remove_dir_all(parent).unwrap();
    }
}
