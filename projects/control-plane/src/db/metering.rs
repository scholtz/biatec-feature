use async_trait::async_trait;
use serde::Serialize;

use super::Result;

/// What an organization has used, by day. For its administrators.
#[async_trait]
pub trait Metering: Send + Sync {
    /// Evaluations of the flags of all projects of the organization, reported by the edges,
    /// for the last `days` days. Days without any are missing.
    async fn evaluations(&self, organization: &str, days: i64) -> Result<Vec<DayCount>>;

    /// API requests of the organization that the edges have answered, for the last `days`
    /// days, also of projects that are gone. Days without any are missing.
    async fn requests(&self, organization: &str, days: i64) -> Result<Vec<DayCount>>;

    /// Entries in the audit log of the organization, for the last `days` days. With `quota`
    /// only those that count for it, such as `mail`.
    async fn entries(
        &self,
        organization: &str,
        days: i64,
        quota: Option<&str>,
    ) -> Result<Vec<DayCount>>;
}

#[derive(Debug, Clone, Serialize)]
pub struct DayCount {
    /// As in `2027-01-31`.
    pub day: String,
    pub count: i64,
}
