use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use uuid::Uuid;

use super::{Result, UnitOfWork};

/// What the edges send.
#[async_trait]
pub trait Telemetry: Send + Sync {
    /// Stores one batch of events.
    async fn report(&self) -> Result<Box<dyn Report>>;

    /// Replaces what this instance has said before.
    async fn save_status(&self, status: &EdgeStatus) -> Result<()>;
}

/// The transaction of one batch. All times are Unix times in milliseconds.
#[async_trait]
pub trait Report: UnitOfWork {
    /// False when the batch is stored already.
    async fn is_new(&mut self, batch: Uuid) -> Result<bool>;

    async fn projects_of_experiments(&mut self, experiments: &[Uuid]) -> Result<Vec<String>>;

    /// Those that exist, with their organizations. None of them can be deleted until the
    /// end of the transaction. They are locked in the order of their keys.
    async fn keep_projects(&mut self, projects: &[&str]) -> Result<BTreeMap<String, String>>;

    /// How many events of today each of these projects has stored. Nobody else can count
    /// more for them until the end of the transaction. `projects` has to be in order.
    async fn stored_today(&mut self, projects: &[&str]) -> Result<BTreeMap<String, i64>>;

    /// `stored_today` was called for these projects before.
    async fn count_stored(&mut self, added: &BTreeMap<String, i64>) -> Result<()>;

    async fn running_experiments(
        &mut self,
        projects: &[&str],
        environment: &str,
    ) -> Result<Vec<RunningExperiment>>;

    /// Which of these experiments and units have an exposure.
    async fn exposed(&mut self, units: &[(Uuid, &str)]) -> Result<BTreeSet<(Uuid, String)>>;

    /// A unit that has an exposure keeps its variant and its first time, and is marked when
    /// the new variant is another one. `exposures` has to be in order.
    async fn add_exposures(&mut self, exposures: &[NewExposure]) -> Result<()>;

    async fn add_metrics(&mut self, environment: &str, metrics: &[NewMetric]) -> Result<()>;

    /// Added to the counts of today. `usage` has to be in order.
    async fn add_usage(&mut self, environment: &str, usage: &[NewUsage]) -> Result<()>;

    /// Added to the requests of today. `requests` has to be in order of the projects, and
    /// `keep_projects` was called for them before. The sums stay when the project or the
    /// organization is deleted.
    async fn add_requests(&mut self, requests: &[NewRequests]) -> Result<()>;
}

#[derive(Debug, Clone)]
pub struct EdgeStatus {
    pub environment: String,
    pub instance: String,
    pub version: String,
    /// Revision by project.
    pub revisions: BTreeMap<String, u64>,
    pub last_error: String,
}

/// Only the names: the previous version has to store events also when an experiment has
/// metrics that it does not know yet.
#[derive(Debug, Clone)]
pub struct RunningExperiment {
    pub id: Uuid,
    pub project: String,
    /// Those that get units.
    pub variants: Vec<String>,
    /// Names of the events that its metrics use.
    pub events: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewExposure {
    pub experiment: Uuid,
    pub unit: String,
    pub variant: String,
    /// The unit has seen more than one variant.
    pub multiple: bool,
    pub first_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewMetric {
    pub project: String,
    pub name: String,
    pub unit: String,
    pub value: f64,
    pub at: i64,
    /// The custom fields as the JSON object that was sent, within the limits.
    pub fields: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewUsage {
    pub project: String,
    pub flag: String,
    pub variant: String,
    pub count: i64,
}

/// API requests of one project, which are what the hosted service bills.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRequests {
    pub organization: String,
    pub project: String,
    pub count: i64,
}
