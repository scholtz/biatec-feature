//! In-memory copy of the current snapshots, shared by all edge connections.
//!
//! Each replica has its own copy. PostgreSQL notifications announce changes;
//! polling covers notifications that were missed during a reconnect.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use biatec_proto::sha256;
use biatec_proto::sync::{Snapshot, SnapshotContent};
use biatec_signing::{Signer, Statement};
use prost::Message;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::watch;
use tracing::{info, warn};

pub const CHANNEL: &str = "biatec_snapshots";
const POLL: Duration = Duration::from_secs(10);

type Key = (String, String);

#[derive(Default)]
struct State {
    /// By environment and project.
    snapshots: BTreeMap<Key, Arc<Snapshot>>,
    /// Edge key hash to environment.
    edge_keys: HashMap<Vec<u8>, String>,
}

#[derive(Default)]
pub struct Hub {
    state: ArcSwap<State>,
    changes: watch::Sender<u64>,
    signer: Option<Signer>,
}

impl Hub {
    pub fn new(signer: Option<Signer>) -> Self {
        Self { signer, ..Default::default() }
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

    pub async fn refresh(&self, db: &PgPool) -> sqlx::Result<()> {
        let current: Vec<(String, String, i64)> = sqlx::query_as(
            "select environment, project, max(revision) from snapshots
             group by environment, project",
        )
        .fetch_all(db)
        .await?;
        let edge_keys: HashMap<Vec<u8>, String> =
            sqlx::query_as("select hash, environment from edge_keys")
                .fetch_all(db)
                .await?
                .into_iter()
                .collect();

        let old = self.state.load_full();
        let mut snapshots = BTreeMap::new();
        for (environment, project, revision) in current {
            let key = (environment, project);
            let known = old.snapshots.get(&key).filter(|s| s.revision == revision as u64);
            let snapshot = match known {
                Some(snapshot) => snapshot.clone(),
                None => match load(db, &key, revision).await? {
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
    pub async fn run(self: Arc<Self>, db: PgPool) {
        loop {
            if let Err(error) = self.listen(&db).await {
                warn!(%error, "snapshot listener lost the database, retrying");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn listen(&self, db: &PgPool) -> sqlx::Result<()> {
        let mut listener = PgListener::connect_with(db).await?;
        listener.listen(CHANNEL).await?;
        info!("listening for snapshot changes");
        loop {
            self.refresh(db).await?;
            // A timeout is a regular poll. `None` is a lost connection.
            if let Ok(None) =
                tokio::time::timeout(POLL, listener.try_recv()).await.transpose_ok()?
            {
                return Ok(());
            }
        }
    }
}

/// Lifts the inner error out of a timeout result.
trait TransposeOk<T> {
    fn transpose_ok(self) -> sqlx::Result<Result<T, ()>>;
}

impl<T, E> TransposeOk<T> for Result<sqlx::Result<T>, E> {
    fn transpose_ok(self) -> sqlx::Result<Result<T, ()>> {
        match self {
            Ok(inner) => inner.map(Ok),
            Err(_) => Ok(Err(())),
        }
    }
}

async fn load(db: &PgPool, key: &Key, revision: i64) -> sqlx::Result<Option<Snapshot>> {
    let row: Option<(i32, Vec<u8>, Vec<u8>, i64)> = sqlx::query_as(
        "select schema_version, checksum, content, extract(epoch from created_at)::bigint
         from snapshots
         where environment = $1 and project = $2 and revision = $3",
    )
    .bind(&key.0)
    .bind(&key.1)
    .bind(revision)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(schema_version, checksum, content, published_at)| Snapshot {
        schema_version: schema_version as u32,
        environment: key.0.clone(),
        project: key.1.clone(),
        revision: revision as u64,
        checksum,
        content,
        published_at,
        ..Default::default()
    }))
}
