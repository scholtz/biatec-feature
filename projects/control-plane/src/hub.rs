//! In-memory copy of the current snapshots, shared by all edge connections.
//!
//! Each replica has its own copy. The database announces changes; polling covers
//! announcements that were missed during a reconnect.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use biatec_proto::sha256;
use biatec_proto::sync::{Snapshot, SnapshotContent};
use biatec_signing::{Signer, Statement};
use prost::Message;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::db::{self, Published, Snapshots};

const POLL: Duration = Duration::from_secs(10);

type Key = (String, String);

#[derive(Default)]
struct State {
    /// By environment and project.
    snapshots: BTreeMap<Key, Arc<Snapshot>>,
    /// Edge key hash to environment.
    edge_keys: HashMap<Vec<u8>, String>,
}

pub struct Hub {
    source: Arc<dyn Snapshots>,
    state: ArcSwap<State>,
    changes: watch::Sender<u64>,
    signer: Option<Signer>,
}

impl Hub {
    pub fn new(source: Arc<dyn Snapshots>, signer: Option<Signer>) -> Self {
        Self { source, signer, state: ArcSwap::default(), changes: watch::Sender::default() }
    }

    pub fn signer(&self) -> Option<&Signer> {
        self.signer.as_ref()
    }

    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub fn environment_of(&self, edge_key_hash: &[u8]) -> Option<String> {
        self.state.load().edge_keys.get(edge_key_hash).cloned()
    }

    pub fn snapshots(&self, environment: &str) -> Vec<Arc<Snapshot>> {
        let state = self.state.load();
        let selected = state.snapshots.iter().filter(|((env, _), _)| env == environment);
        selected.map(|(_, snapshot)| snapshot.clone()).collect()
    }

    pub fn snapshot(&self, environment: &str, project: &str) -> Option<Arc<Snapshot>> {
        self.state.load().snapshots.get(&(environment.to_owned(), project.to_owned())).cloned()
    }

    pub async fn refresh(&self) -> db::Result<()> {
        let current = self.source.published().await?;
        let edge_keys = self.source.edge_keys().await?;

        let old = self.state.load_full();
        let mut snapshots = BTreeMap::new();
        for published in current {
            let key = (published.environment.clone(), published.project.clone());
            let revision = published.revision as u64;
            let known = old.snapshots.get(&key).filter(|s| s.revision == revision);
            let snapshot = match known {
                Some(snapshot) => snapshot.clone(),
                None => match self.load(published).await? {
                    Some(snapshot) => Arc::new(self.signed(snapshot)),
                    // Replaced or deleted since the first query. The
                    // notification for that starts another refresh.
                    None => match old.snapshots.get(&key) {
                        Some(previous) => previous.clone(),
                        None => continue,
                    },
                },
            };
            snapshots.insert(key, snapshot);
        }
        let changed = edge_keys != old.edge_keys
            || snapshots.len() != old.snapshots.len()
            || snapshots
                .iter()
                .any(|(k, s)| old.snapshots.get(k).is_none_or(|o| o.revision != s.revision));
        self.state.store(Arc::new(State { snapshots, edge_keys }));
        if changed {
            self.changes.send_modify(|n| *n += 1);
        }
        Ok(())
    }

    async fn load(&self, published: Published) -> db::Result<Option<Snapshot>> {
        let stored = self.source.snapshot(&published).await?;
        Ok(stored.map(|stored| Snapshot {
            schema_version: stored.schema_version as u32,
            environment: published.environment,
            project: published.project,
            revision: published.revision as u64,
            checksum: stored.checksum,
            content: stored.content,
            published_at: stored.published_at,
            ..Default::default()
        }))
    }

    /// Signing takes less than a millisecond and always gives the same result, so
    /// it is repeated after a start instead of stored. A new key needs no more.
    fn signed(&self, mut snapshot: Snapshot) -> Snapshot {
        let Some(signer) = &self.signer else { return snapshot };
        let content = match SnapshotContent::decode(snapshot.content.as_slice()) {
            Ok(content) if sha256(&snapshot.content) == snapshot.checksum => content,
            // Edges refuse it anyway.
            _ => {
                warn!(project = snapshot.project, "a damaged snapshot is not signed");
                return snapshot;
            }
        };
        let signature = signer.sign(&Statement {
            project: &snapshot.project,
            environment: &snapshot.environment,
            revision: snapshot.revision,
            schema_version: snapshot.schema_version,
            content: &snapshot.checksum,
            definition: &sha256(&content.flag_configuration),
        });
        match signature {
            Ok(signature) => {
                snapshot.signature = signature;
                snapshot.signing_key = signer.public_key().id().into();
            }
            Err(error) => warn!(project = snapshot.project, %error, "not signed"),
        }
        snapshot
    }

    /// Keeps the copy current. Never returns.
    pub async fn run(self: Arc<Self>) {
        loop {
            if let Err(error) = self.listen().await {
                warn!(%error, "snapshot listener lost the database, retrying");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn listen(&self) -> db::Result<()> {
        let mut changes = self.source.changes().await?;
        info!("listening for snapshot changes");
        loop {
            self.refresh().await?;
            if !changes.wait(POLL).await? {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::*;
    use crate::db::{Changes, Error, StoredSnapshot};

    #[derive(Default)]
    struct Source {
        published: Mutex<Vec<Published>>,
        edge_keys: Mutex<HashMap<Vec<u8>, String>>,
        /// Projects whose snapshot is replaced before it can be read.
        replaced: Mutex<Vec<String>>,
        read: AtomicUsize,
        listeners: AtomicUsize,
    }

    impl Source {
        fn publish(&self, project: &str, revision: i64) {
            let mut published = self.published.lock().unwrap();
            published.retain(|p| p.project != project);
            let (environment, project) = ("production".into(), project.into());
            published.push(Published { environment, project, revision });
        }
    }

    #[async_trait]
    impl Snapshots for Source {
        async fn published(&self) -> db::Result<Vec<Published>> {
            Ok(self.published.lock().unwrap().clone())
        }

        async fn snapshot(&self, of: &Published) -> db::Result<Option<StoredSnapshot>> {
            self.read.fetch_add(1, Ordering::SeqCst);
            let content = of.revision.to_string().into_bytes();
            let stored = StoredSnapshot {
                schema_version: 1,
                checksum: sha256(&content),
                content,
                published_at: 0,
            };
            Ok((!self.replaced.lock().unwrap().contains(&of.project)).then_some(stored))
        }

        async fn edge_keys(&self) -> db::Result<HashMap<Vec<u8>, String>> {
            Ok(self.edge_keys.lock().unwrap().clone())
        }

        async fn changes(&self) -> db::Result<Box<dyn Changes>> {
            match self.listeners.fetch_add(1, Ordering::SeqCst) {
                0 => Err(Error::Unavailable("starting".into())),
                1 => Ok(Box::new(Silent { lost: true })),
                _ => Ok(Box::new(Silent { lost: false })),
            }
        }
    }

    /// Announces nothing.
    struct Silent {
        lost: bool,
    }

    #[async_trait]
    impl Changes for Silent {
        async fn wait(&mut self, time: Duration) -> db::Result<bool> {
            if !self.lost {
                tokio::time::sleep(time).await;
            }
            Ok(!self.lost)
        }
    }

    fn revision(hub: &Hub, project: &str) -> Option<u64> {
        hub.snapshot("production", project).map(|snapshot| snapshot.revision)
    }

    #[tokio::test]
    async fn only_new_snapshots_are_read_and_announced() {
        let source = Arc::new(Source::default());
        source.publish("shop", 1);
        source.publish("web", 1);
        let hub = Hub::new(source.clone(), None);
        let mut changes = hub.changes();
        hub.refresh().await.unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        hub.refresh().await.unwrap();
        assert!(!changes.has_changed().unwrap(), "nothing is new");
        source.publish("shop", 2);
        hub.refresh().await.unwrap();
        assert!(changes.has_changed().unwrap());
        assert_eq!((revision(&hub, "shop"), revision(&hub, "web")), (Some(2), Some(1)));
        assert_eq!(source.read.load(Ordering::SeqCst), 3);

        changes.mark_unchanged();
        source.edge_keys.lock().unwrap().insert(b"key".to_vec(), "production".into());
        hub.refresh().await.unwrap();
        assert!(changes.has_changed().unwrap(), "edges have to check their keys again");
        assert_eq!(hub.environment_of(b"key").as_deref(), Some("production"));
    }

    #[tokio::test]
    async fn a_snapshot_that_is_replaced_meanwhile_does_not_disappear() {
        let source = Arc::new(Source::default());
        source.publish("shop", 1);
        let hub = Hub::new(source.clone(), None);
        hub.refresh().await.unwrap();
        source.publish("shop", 2);
        source.publish("new", 1);
        *source.replaced.lock().unwrap() = vec!["shop".into(), "new".into()];
        hub.refresh().await.unwrap();
        assert_eq!((revision(&hub, "shop"), revision(&hub, "new")), (Some(1), None));
    }

    #[tokio::test(start_paused = true)]
    async fn the_copy_stays_current_without_announcements_and_after_failures() {
        let source = Arc::new(Source::default());
        let hub = Arc::new(Hub::new(source.clone(), None));
        let running = tokio::spawn(hub.clone().run());
        // One failure to connect, one lost connection, and then only silence.
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(source.listeners.load(Ordering::SeqCst), 3);
        source.publish("shop", 1);
        tokio::time::sleep(POLL * 2).await;
        assert_eq!(revision(&hub, "shop"), Some(1));
        running.abort();
    }
}
