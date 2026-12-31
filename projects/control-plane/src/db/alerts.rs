use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

use super::{Result, Timestamp};

/// What the operator should look at.
#[async_trait]
pub trait Alerts: Send + Sync {
    /// Those that nobody acknowledged first, then the newest.
    async fn alerts(&self, limit: i64) -> Result<Vec<AlertRecord>>;

    /// Who has created at least this many organizations in the month, given by its first
    /// day.
    async fn organization_creators(&self, month: &str, at_least: i64) -> Result<Vec<Creator>>;

    /// Removes alerts that were raised more than 400 days ago.
    async fn forget_old_alerts(&self) -> Result<()>;
}

#[async_trait]
pub trait AlertChanges: Send {
    /// False when this kind, subject and period were noted before.
    async fn insert_alert(&mut self, alert: &NewAlert) -> Result<bool>;

    /// False when there is no such alert that nobody acknowledged.
    async fn acknowledge_alert(&mut self, id: Uuid, by: &str) -> Result<bool>;
}

#[derive(Debug, Clone)]
pub struct NewAlert {
    pub id: Uuid,
    pub kind: &'static str,
    pub subject: String,
    pub period: String,
    /// What the alert is about: a count, or cents.
    pub amount: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertRecord {
    pub id: Uuid,
    pub kind: String,
    pub subject: String,
    pub period: String,
    pub amount: i64,
    pub raised_at: Timestamp,
    pub acknowledged_at: Option<Timestamp>,
    pub acknowledged_by: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Creator {
    pub provider: String,
    pub username: String,
    pub created: i64,
}
