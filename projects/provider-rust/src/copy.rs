//! The saved copy of the flags (docs/PROVIDERS.md, section 6): what every copy has in common,
//! and the one in a directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::options::trim;
use crate::provider::Clock;
use crate::source::Snapshot;

/// A snapshot that was saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub snapshot: Snapshot,
    /// Milliseconds since 1970 when the copy was saved.
    pub saved_at: i64,
}

/// What is kept between two starts of the application. A store of its own can be given to the
/// provider in [`crate::Parts`].
#[async_trait]
pub trait CopyStore: Send + Sync {
    /// The saved snapshot, or nothing if there is none or it cannot be used.
    async fn read(&self) -> Option<Saved>;
    /// Saves the snapshot.
    async fn write(&self, snapshot: &Snapshot) -> Result<(), String>;
    /// Deletes the copy.
    async fn clear(&self);
    /// Releases what the store holds, such as a connection. The store may be used again.
    async fn close(&self) {}
}

/// The text that tells which flags a copy holds: the address of the edge, the project, the hash
/// of the key and, for a domain-scoped provider, the domain, as compact JSON.
pub fn copy_source(
    address: &str,
    project: Option<&str>,
    key: &str,
    domain: Option<&str>,
) -> String {
    let key = sha256_hex(trim(key));
    let mut parts = vec![address, project.unwrap_or(""), &key];
    parts.extend(domain);
    Value::from(parts).to_string()
}

pub(crate) fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// What is written of a snapshot, with the identity of the copy.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Content<'a> {
    pub id: &'a str,
    pub flags: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<&'a Map<String, Value>>,
    pub saved_at: i64,
}

/// The largest whole number that every Biatec provider reads exactly.
const MAX_TIME_MS: f64 = 9_007_199_254_740_991.0;

/// The snapshot in `content`, when it is the one of `id`.
pub(crate) fn saved(content: &Value, id: &str) -> Option<Saved> {
    if content["id"].as_str()? != id {
        return None;
    }
    let flags = content["flags"].as_str()?.to_owned();
    // A time that no clock gives is not a copy of ours.
    let saved_at =
        content["savedAt"].as_f64().filter(|at| (0.0..=MAX_TIME_MS).contains(at))? as i64;
    let context = content["context"].as_object().cloned();
    Some(Saved { snapshot: Snapshot { flags, context }, saved_at })
}

/// The copies that have to be deleted, by name: none of them is used before it is gone. It is
/// kept outside of the stores, because a provider that is started again, or another one of the
/// process, has a store of its own.
#[derive(Default)]
pub(crate) struct Deletions(Mutex<HashMap<String, u64>>);

static REQUEST: AtomicU64 = AtomicU64::new(1);
pub(crate) static DELETIONS: LazyLock<Deletions> = LazyLock::new(Deletions::default);

impl Deletions {
    /// Notes that the copy has to go.
    pub fn want(&self, name: &str) -> u64 {
        let request = REQUEST.fetch_add(1, Ordering::Relaxed);
        self.lock().insert(name.to_owned(), request);
        request
    }

    /// The request that is open for this copy, if any.
    pub fn of(&self, name: &str) -> Option<u64> {
        self.lock().get(name).copied()
    }

    /// The copy of this request is gone or replaced. A request made since then stays.
    pub fn done(&self, name: &str, request: Option<u64>) {
        let mut pending = self.lock();
        if request.is_some() && pending.get(name).copied() == request {
            pending.remove(name);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The last flags in a file. The name tells the edge and the project, the content does not hold
/// the key of the SDK, and only the owner can read it. Anything that is not as expected counts
/// as no copy.
pub struct DirectoryCopy {
    directory: PathBuf,
    file: PathBuf,
    id: String,
    clock: Arc<dyn Clock>,
}

impl DirectoryCopy {
    /// `source` is what [`copy_source`] gives.
    pub fn new(directory: impl Into<PathBuf>, source: &str, clock: Arc<dyn Clock>) -> Self {
        let directory = directory.into();
        let id = sha256_hex(source);
        let file = directory.join(format!("{}.json", &id[..24]));
        Self { directory, file, id, clock }
    }

    fn name(&self) -> String {
        self.file.to_string_lossy().into_owned()
    }
}

/// Runs what reads or writes files aside, so that the runtime is not blocked.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(std::io::Error::other)?
}

fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A file that somebody else put there is not ours. Windows has no owners in this sense.
#[cfg(unix)]
fn ours(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.is_file() && metadata.uid() == rustix::process::getuid().as_raw()
}

#[cfg(not(unix))]
fn ours(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file()
}

/// Written next to the file and renamed, so that nobody reads half of it.
fn replace(directory: &Path, file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;

    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)?;

    let temporary = file.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        REQUEST.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut target = options.open(&temporary)?;
        // Whatever the mask of the process says.
        #[cfg(unix)]
        target.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        target.write_all(text.as_bytes())?;
        drop(target);
        std::fs::rename(&temporary, file)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[async_trait]
impl CopyStore for DirectoryCopy {
    async fn read(&self) -> Option<Saved> {
        let (file, name) = (self.file.clone(), self.name());
        let text = aside(move || {
            // A copy that had to be deleted is not used: it is deleted now, if it is not gone.
            if let Some(wanted) = DELETIONS.of(&name) {
                remove(&file)?;
                DELETIONS.done(&name, Some(wanted));
                return Ok(None);
            }
            if !ours(&std::fs::metadata(&file)?) {
                return Ok(None);
            }
            std::fs::read_to_string(&file).map(Some)
        })
        .await
        .ok()??;
        let content: Value = serde_json::from_str(&text).ok()?;
        (content["version"] == 1).then(|| saved(&content, &self.id)).flatten()
    }

    async fn write(&self, snapshot: &Snapshot) -> Result<(), String> {
        #[derive(Serialize)]
        struct File<'a> {
            version: u8,
            #[serde(flatten)]
            content: Content<'a>,
        }
        // A deletion that is asked for while this is written still counts.
        let replaced = DELETIONS.of(&self.name());
        let text = serde_json::to_string(&File {
            version: 1,
            content: Content {
                id: &self.id,
                flags: &snapshot.flags,
                context: snapshot.context.as_ref(),
                saved_at: self.clock.now_ms(),
            },
        })
        .map_err(|e| e.to_string())?;
        let (directory, file) = (self.directory.clone(), self.file.clone());
        aside(move || replace(&directory, &file, &text)).await.map_err(|e| e.to_string())?;
        DELETIONS.done(&self.name(), replaced);
        Ok(())
    }

    async fn clear(&self) {
        let wanted = DELETIONS.want(&self.name());
        let file = self.file.clone();
        match aside(move || remove(&file)).await {
            Ok(()) => DELETIONS.done(&self.name(), Some(wanted)),
            Err(e) => log::warn!("Biatec Feature: the copy of the flags was not deleted: {e}"),
        }
    }
}
