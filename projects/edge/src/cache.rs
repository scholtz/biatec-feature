//! Snapshots that survive a restart.

use std::io::{Result, Write};
use std::path::PathBuf;

/// Has one entry for each project. Whoever reads them has to check them.
pub trait Cache: Send + Sync {
    /// Of all entries, also of those that cannot be read.
    fn ids(&self) -> Result<Vec<String>>;

    fn read(&self, id: &str) -> Result<Vec<u8>>;

    /// Replaces the entry, or leaves the old one as it is.
    fn write(&self, id: &str, data: &[u8]) -> Result<()>;

    fn remove(&self, id: &str) -> Result<()>;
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
    }

    impl Cache for Memory {
        fn ids(&self) -> Result<Vec<String>> {
            Ok(self.entries.lock().unwrap().keys().cloned().collect())
        }

        fn read(&self, id: &str) -> Result<Vec<u8>> {
            self.entries.lock().unwrap().get(id).cloned().ok_or(ErrorKind::NotFound.into())
        }

        fn write(&self, id: &str, data: &[u8]) -> Result<()> {
            if self.full.load(Ordering::Relaxed) {
                return Err(Error::from(ErrorKind::StorageFull));
            }
            self.entries.lock().unwrap().insert(id.into(), data.into());
            Ok(())
        }

        fn remove(&self, id: &str) -> Result<()> {
            self.entries.lock().unwrap().remove(id);
            Ok(())
        }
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
