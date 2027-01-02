use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

use super::{Result, Timestamp};

/// The data warehouses of organizations, and what is sent to them.
#[async_trait]
pub trait Warehouses: Send + Sync {
    /// By organization and kind.
    async fn warehouses(&self) -> Result<Vec<WarehouseRecord>>;

    /// Takes the right to send until `until`, under a name that nobody else uses. False while
    /// another has it.
    async fn claim_warehouse(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool>;

    /// Saves the day up to which everything is sent, and keeps the right of `holder` until
    /// the later `until`. False when that right is gone: the warehouse was changed or
    /// deleted, its organization is blocked, or another has taken it over.
    async fn hold_warehouse(
        &self,
        id: Uuid,
        holder: &str,
        until: i64,
        through: &str,
    ) -> Result<bool>;

    /// The day up to which everything is sent, and what went wrong last, else empty. Also
    /// gives back the right to send, which nobody can take before `retry_at`. Does nothing
    /// when `holder` has lost that right.
    async fn settle_warehouse(
        &self,
        id: Uuid,
        holder: &str,
        through: &str,
        problem: &str,
        retry_at: i64,
    ) -> Result<()>;

    /// Forgets what went wrong, and ends the wait that follows it. Does nothing while
    /// somebody sends.
    async fn resume_warehouse(&self, id: Uuid) -> Result<()>;

    /// Notes now as the time of the second variant of those that have none: from before
    /// this was noted, or reported to a replica of the previous version.
    async fn mark_multiple(&self, organization: &str) -> Result<()>;

    /// Experiment exposures that happened on the day, and those of earlier days from
    /// `since` whose unit saw a second variant on it, in the order of a fixed key.
    async fn exported_exposures(
        &self,
        organization: &str,
        since: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedExposure>>;

    /// Metric events of the day, likewise.
    async fn exported_events(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvent>>;

    /// Counts of evaluations of the day, likewise.
    async fn exported_evaluations(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvaluation>>;
}

/// What an administrator changes, together with its entry in the log.
#[async_trait]
pub trait WarehouseChanges: Send {
    /// Creates it, or changes the settings and the secret of the one of this kind. Whoever
    /// is sending to it loses the right to.
    async fn save_warehouse(&mut self, warehouse: &WarehouseSettings<'_>) -> Result<()>;

    /// False when there is none.
    async fn delete_warehouse(&mut self, organization: &str, kind: &str) -> Result<bool>;
}

#[derive(Debug)]
pub struct WarehouseSettings<'a> {
    pub id: Uuid,
    pub organization: &'a str,
    pub kind: &'a str,
    /// JSON without secrets.
    pub settings: &'a str,
    pub secret: &'a str,
    /// For a new one only: the day that sending starts with.
    pub first_day: &'a str,
}

#[derive(Debug, Clone)]
pub struct WarehouseRecord {
    pub id: Uuid,
    pub organization: String,
    pub kind: String,
    pub settings: String,
    pub secret: String,
    pub first_day: String,
    pub exported_through: String,
    pub problem: String,
}

#[derive(Debug, Serialize)]
pub struct ExportedExposure {
    pub project: String,
    pub environment: String,
    pub experiment: String,
    /// Another experiment can get the key of a deleted one, never its id.
    pub experiment_id: String,
    pub flag: String,
    pub unit: String,
    pub variant: String,
    /// The unit has also seen another variant.
    pub multiple: bool,
    pub at: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct ExportedEvent {
    pub project: String,
    pub environment: String,
    pub name: String,
    pub unit: String,
    pub value: f64,
    pub at: Timestamp,
    /// The custom fields as a JSON object. Left out without any, so that such rows are the
    /// same as those of earlier versions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ExportedEvaluation {
    pub project: String,
    pub environment: String,
    pub flag: String,
    pub variant: String,
    pub day: String,
    pub count: i64,
}
