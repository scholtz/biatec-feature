use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{Result, Timestamp};
use crate::model::{GuardMetric, Metric, MetricKind, NewExperiment};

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

    /// Starts to measure a step of a rollout that watches metrics. It is stored like an
    /// experiment, so that edges record who has which variant and metrics are kept, but it is
    /// not one of the experiments that people see.
    async fn open_guard(&mut self, guard: &NewGuard<'_>) -> Result<()>;
    /// The measurement of a rollout. Locks nothing.
    async fn guard(&mut self, series: Uuid) -> Result<Option<GuardWindow>>;
    /// Ends it and deletes what was measured. False when there was none.
    async fn close_guard(&mut self, series: Uuid) -> Result<bool>;
    /// The series whose window measures this flag in this environment.
    async fn guarding(
        &mut self,
        project: &str,
        environment: &str,
        flag: &str,
    ) -> Result<Option<Uuid>>;
    /// The series that are being measured, with their projects.
    async fn guards(&mut self) -> Result<Vec<(String, Uuid)>>;
}

pub struct NewGuard<'a> {
    pub id: Uuid,
    pub metrics: &'a [GuardMetric],
    pub series: Uuid,
    pub project: &'a str,
    pub environment: &'a str,
    pub flag: &'a str,
    /// The variant that is replaced.
    pub from: &'a str,
    /// The variant that is rolled out, and its share in thousandths of a percent.
    pub to: &'a str,
    pub share: u32,
}

impl NewGuard<'_> {
    pub fn key(&self) -> String {
        let measurement = self.id.simple().to_string();
        format!("rollout-{}-{}", self.series.simple(), &measurement[..8])
    }

    /// Whether a key is of a measurement, and not of an experiment that a person has made.
    pub fn is_key(key: &str) -> bool {
        let hex = |part: &str, length| {
            part.len() == length && part.bytes().all(|b| b.is_ascii_hexdigit())
        };
        let parts = key.strip_prefix("rollout-").and_then(|rest| rest.split_once('-'));
        parts.is_some_and(|(series, window)| hex(series, 32) && hex(window, 8))
    }

    pub fn allocation(&self) -> BTreeMap<&str, u32> {
        BTreeMap::from([(self.from, 100_000 - self.share), (self.to, self.share)])
    }
}

/// The measurement of one step.
#[derive(Debug, Clone)]
pub struct GuardWindow {
    pub id: Uuid,
    pub environment: String,
    pub flag: String,
    pub from: String,
    /// Weights of the two variants during the step.
    pub allocation: BTreeMap<String, u32>,
}

/// What the statistics of an experiment are calculated from.
#[async_trait]
pub trait Results: Send {
    /// Every following statement of this transaction has to end within this time, or
    /// fails with `Error::Unavailable`.
    async fn limit_time(&mut self, time: Duration) -> Result<()>;
    async fn plan(&mut self, project: &str, key: &str) -> Result<Option<ExperimentPlan>>;
    /// The events of the project that were stored today, counted only where there is a limit.
    async fn events_today(&mut self, project: &str) -> Result<i64>;
    /// Units by variant, without the excluded ones.
    async fn units(&mut self, experiment: Uuid) -> Result<BTreeMap<String, i64>>;
    /// The units after `after`, in order, for programs that join them with other data.
    async fn exposures(
        &mut self,
        experiment: Uuid,
        after: &str,
        limit: i64,
    ) -> Result<Vec<ExposureRow>>;
    /// Those that have seen more than one variant.
    async fn count_excluded(&mut self, experiment: Uuid) -> Result<i64>;
    /// Only events after the exposure count, because others cannot be an effect of it.
    /// Values above `max_value` do not count, as their squares can be out of range. The
    /// events of the `before_days` before the exposure are the covariate.
    async fn totals(
        &mut self,
        project: &str,
        plan: &ExperimentPlan,
        event: &str,
        kind: MetricKind,
        max_value: f64,
        before_days: i64,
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

/// The first exposure of a unit. The time is in milliseconds since 1970.
#[derive(Debug, Clone)]
pub struct ExposureRow {
    pub unit: String,
    pub variant: String,
    /// It has seen more than one variant, so that it does not count.
    pub multiple: bool,
    pub first_at: i64,
}

/// Sums over the units of one variant.
#[derive(Debug, Clone)]
pub struct VariantTotals {
    pub variant: String,
    pub units: i64,
    pub sum: f64,
    pub sum_of_squares: f64,
    /// The same sums for what the unit did before its exposure, which is
    /// zero for units without events, and the sum of products of both.
    pub sum_before: f64,
    pub sum_of_squares_before: f64,
    pub sum_of_products: f64,
    /// Units that did something before.
    pub covered: i64,
}
