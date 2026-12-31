use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

use super::{Result, Timestamp};

/// What people tell the operator.
#[async_trait]
pub trait Feedback: Send + Sync {
    /// Those that are not done first, then the newest.
    async fn feedback(&self, limit: i64) -> Result<Vec<FeedbackRecord>>;

    /// Removes what is older than 400 days.
    async fn forget_old_feedback(&self) -> Result<()>;
}

#[async_trait]
pub trait FeedbackChanges: Send {
    /// How much the person has sent in the last 24 hours.
    async fn count_recent_feedback(&mut self, person: Uuid) -> Result<i64>;

    async fn insert_feedback(&mut self, feedback: &NewFeedback<'_>) -> Result<()>;

    /// False when there is none with this id.
    async fn set_feedback_status(&mut self, id: Uuid, status: &str) -> Result<bool>;
}

#[derive(Debug)]
pub struct NewFeedback<'a> {
    pub id: Uuid,
    pub organization: &'a str,
    pub person: Uuid,
    pub name: &'a str,
    pub page: &'a str,
    pub message: &'a str,
}

#[derive(Debug, Serialize)]
pub struct FeedbackRecord {
    pub id: Uuid,
    pub organization: String,
    pub name: String,
    pub page: String,
    pub message: String,
    /// `new` or `done`.
    pub status: String,
    pub created_at: Timestamp,
}
