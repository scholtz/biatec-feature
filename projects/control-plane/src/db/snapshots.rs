use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;

use super::Result;

/// What the edges get. The hub keeps a copy of it in memory.
#[async_trait]
pub trait Snapshots: Send + Sync {
    /// The current revision of every project in every environment.
    async fn published(&self) -> Result<Vec<Published>>;

    /// `None` when it was replaced or deleted meanwhile.
    async fn snapshot(&self, of: &Published) -> Result<Option<StoredSnapshot>>;

    /// Hashes of the edge keys, and the environment of each.
    async fn edge_keys(&self) -> Result<HashMap<Vec<u8>, String>>;

    /// Hears of `Publishing::announce` on all replicas.
    async fn changes(&self) -> Result<Box<dyn Changes>>;
}

#[async_trait]
pub trait Changes: Send {
    /// Returns after an announcement, or when this time is over. False when the
    /// connection is lost and some can be missing.
    async fn wait(&mut self, time: Duration) -> Result<bool>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub environment: String,
    pub project: String,
    pub revision: i64,
}

#[derive(Debug, Clone)]
pub struct StoredSnapshot {
    pub schema_version: i32,
    pub checksum: Vec<u8>,
    pub content: Vec<u8>,
    /// Unix time in seconds.
    pub published_at: i64,
}
