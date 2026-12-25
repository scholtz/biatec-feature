use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{Result, Timestamp};
use crate::model::{Metric, MetricKind, NewExperiment};

#[async_trait]
pub trait Experiments: Send {
    async fn insert_experiment(
        &mut self,
        id: Uuid,
        project: &str,
        experiment: &NewExperiment,
    ) -> Result<ExperimentRecord>;
    /// Locks it.
    async fn experiment(&mut self, project: &str, key: &str) -> Result<Option<ExperimentState>>;
    /// `allocation` has the weight of each variant.
    async fn start_experiment(
        &mut self,
        id: Uuid,
        allocation: &BTreeMap<String, u32>,
    ) -> Result<()>;
    async fn stop_experiment(&mut self, id: Uuid) -> Result<()>;
    async fn delete_experiment(&mut self, id: Uuid) -> Result<()>;
    /// The key of an experiment that runs with this flag. Without `environment`, in any.
    async fn running_with(
        &mut self,
        project: &str,
        flag: &str,
        environment: Option<&str>,
    ) -> Result<Option<String>>;
}

/// What the statistics of an experiment are calculated from.
#[async_trait]
pub trait Results: Send {
    /// Every following statement of this transaction has to end within this time, or
    /// fails with `Error::Unavailable`.
    async fn limit_time(&mut self, time: Duration) -> Result<()>;
    async fn plan(&mut self, project: &str, key: &str) -> Result<Option<ExperimentPlan>>;
    /// Units by variant, without the excluded ones.
    async fn units(&mut self, experiment: Uuid) -> Result<BTreeMap<String, i64>>;
    /// Those that have seen more than one variant.
    async fn count_excluded(&mut self, experiment: Uuid) -> Result<i64>;
    /// Only events after the exposure count, because others cannot be an effect of it.
    /// Values above `max_value` do not count, as their squares can be out of range.
    async fn totals(
        &mut self,
        project: &str,
        plan: &ExperimentPlan,
        event: &str,
        kind: MetricKind,
        max_value: f64,
    ) -> Result<Vec<VariantTotals>>;
}

#[derive(Debug, Clone, Serialize)]
pub struct ExperimentRecord {
    pub id: Uuid,
    pub project: String,
    pub key: String,
    pub name: String,
    pub hypothesis: String,
    pub environment: String,
    pub flag: String,
    pub control_variant: String,
    pub metrics: Value,
    pub status: String,
    pub allocation: Option<Value>,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub stopped_at: Option<Timestamp>,
}

#[derive(Debug, Clone)]
pub struct ExperimentState {
    pub id: Uuid,
    pub environment: String,
    pub flag: String,
    pub control_variant: String,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct ExperimentPlan {
    pub id: Uuid,
    pub environment: String,
    pub control_variant: String,
    pub metrics: Vec<Metric>,
    /// Empty before the start.
    pub allocation: BTreeMap<String, u32>,
}

/// Sums over the units of one variant.
#[derive(Debug, Clone)]
pub struct VariantTotals {
    pub variant: String,
    pub units: i64,
    pub sum: f64,
    pub sum_of_squares: f64,
}
