use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;
use uuid::Uuid;

use super::Result;
use crate::model::{FlagConfig, Matcher};

/// What snapshots are made of, and the snapshots themselves.
#[async_trait]
pub trait Publishing: Send {
    /// Those that are not archived, by key.
    async fn active_flags(&mut self, project: &str) -> Result<Vec<ActiveFlag>>;
    /// Of the active flags. Without `environment`, in all of them.
    async fn active_configs(
        &mut self,
        project: &str,
        environment: Option<&str>,
    ) -> Result<Vec<ActiveConfig>>;
    async fn segment_rules(&mut self, project: &str) -> Result<BTreeMap<String, Matcher>>;
    /// Until when the organization of the project is stopped for its free requests, or 0.
    async fn stopped_until(&mut self, project: &str) -> Result<i64>;
    /// By key.
    async fn experiments_in(&mut self, project: &str) -> Result<Vec<RunningRecord>>;
    /// By hash. None when the organization is blocked.
    async fn active_keys(&mut self, project: &str) -> Result<Vec<ActiveKey>>;
    /// In the order in which people see them.
    async fn environments_of(
        &mut self,
        project: &str,
        environment: Option<&str>,
    ) -> Result<Vec<ProjectEnvironment>>;

    async fn last_snapshot(
        &mut self,
        project: &str,
        environment: &str,
    ) -> Result<Option<LastSnapshot>>;
    async fn insert_snapshot(&mut self, snapshot: &NewSnapshot<'_>) -> Result<()>;
    /// This revision and all before it.
    async fn delete_snapshots(
        &mut self,
        project: &str,
        environment: &str,
        until: i64,
    ) -> Result<()>;
    /// Tells all replicas about new snapshots or keys, when the transaction commits.
    async fn announce(&mut self) -> Result<()>;
}

#[derive(Debug, Clone)]
pub struct ActiveFlag {
    pub key: String,
    pub flag_type: String,
    pub variants: BTreeMap<String, Value>,
    pub metadata: BTreeMap<String, Value>,
    pub client_visible: bool,
}

#[derive(Debug, Clone)]
pub struct ActiveConfig {
    pub flag: String,
    pub environment: String,
    pub config: FlagConfig,
}

#[derive(Debug, Clone)]
pub struct RunningRecord {
    pub environment: String,
    pub id: Uuid,
    pub key: String,
    pub flag: String,
    /// `running`, or `draft`, which only collects metrics for later.
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct ActiveKey {
    pub environment: String,
    pub hash: Vec<u8>,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub struct ProjectEnvironment {
    pub key: String,
    /// Whether changes need a second person: the environment is protected, and the
    /// organization uses approvals.
    pub needs_approval: bool,
}

#[derive(Debug, Clone)]
pub struct LastSnapshot {
    pub revision: i64,
    pub checksum: Vec<u8>,
    /// Bytes of the content.
    pub size: i32,
}

pub struct NewSnapshot<'a> {
    pub project: &'a str,
    pub environment: &'a str,
    pub revision: i64,
    pub schema_version: i32,
    pub checksum: &'a [u8],
    pub content: &'a [u8],
}
