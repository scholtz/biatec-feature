use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;

use super::{Result, Timestamp};
use crate::model::{FlagConfig, FlagUpdate, NewFlag, Segment};

#[async_trait]
pub trait Flags: Send {
    async fn flag(&mut self, project: &str, key: &str) -> Result<Option<FlagRecord>>;
    async fn variants(
        &mut self,
        project: &str,
        flag: &str,
    ) -> Result<Option<BTreeMap<String, Value>>>;
    /// `Error::Unique` when it exists.
    async fn insert_flag(&mut self, project: &str, flag: &NewFlag) -> Result<()>;
    /// Increases the version.
    async fn update_flag(&mut self, project: &str, key: &str, update: &FlagUpdate) -> Result<()>;
    async fn delete_flag(&mut self, project: &str, key: &str) -> Result<()>;

    /// `None` when the flag was never configured in the environment.
    async fn config(
        &mut self,
        project: &str,
        flag: &str,
        environment: &str,
    ) -> Result<Option<StoredConfig>>;
    /// The first version is 1.
    async fn save_config(
        &mut self,
        project: &str,
        flag: &str,
        environment: &str,
        config: &FlagConfig,
        updated_by: &str,
    ) -> Result<()>;

    async fn segment(&mut self, project: &str, key: &str) -> Result<Option<SegmentRecord>>;
    /// The first version is 1.
    async fn save_segment(&mut self, project: &str, segment: &Segment) -> Result<()>;
    async fn delete_segment(&mut self, project: &str, key: &str) -> Result<()>;
}

#[derive(Debug, Clone, Serialize)]
pub struct FlagRecord {
    pub project: String,
    pub key: String,
    #[serde(rename = "type")]
    pub flag_type: String,
    pub kind: String,
    pub description: String,
    pub owner: String,
    pub tags: Vec<String>,
    pub variants: Value,
    pub client_visible: bool,
    pub archived: bool,
    pub version: i64,
    pub metadata: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone)]
pub struct StoredConfig {
    pub config: FlagConfig,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SegmentRecord {
    pub project: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub rule: Value,
    pub version: i64,
    pub updated_at: Timestamp,
}
