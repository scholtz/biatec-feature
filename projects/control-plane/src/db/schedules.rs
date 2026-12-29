use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

use super::{Result, Timestamp};
use crate::model::Change;

/// Changes that wait for their time.
///
/// Times are given as seconds from now and compared by the database, so that replicas with clocks
/// that differ by a few seconds agree about what is due.
#[async_trait]
pub trait Schedules: Send {
    async fn insert_schedule(&mut self, schedule: &NewSchedule<'_>) -> Result<()>;

    /// The project of the one that has waited longest, when its time has come. Locks nothing:
    /// take the lock of the project before `due_schedule`, as everything else does.
    async fn due_project(&mut self) -> Result<Option<String>>;

    /// The one of the project that has waited longest, when its time has come. Locks it.
    async fn due_schedule(&mut self, project: &str) -> Result<Option<DueSchedule>>;

    /// `applied`, `failed` or `cancelled`. Only what is waiting changes: false when it does not.
    async fn settle_schedule(
        &mut self,
        id: Uuid,
        status: &str,
        outcome: Option<&str>,
    ) -> Result<bool>;

    /// Cancels what is waiting in a series, except `but`. Returns how many.
    async fn stop_series(&mut self, series: Uuid, but: Uuid, outcome: &str) -> Result<u64>;

    /// The series of a schedule that waits, `None` when it does not wait or is not in this project.
    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>>;
}

pub struct NewSchedule<'a> {
    pub id: Uuid,
    pub project: &'a str,
    pub title: &'a str,
    pub changes: &'a [Change],
    pub due_in_seconds: i64,
    pub series: Option<Uuid>,
    pub approved: bool,
    pub author_id: &'a str,
    pub person: Option<&'a str>,
    pub author: &'a str,
}

#[derive(Debug, Clone)]
pub struct DueSchedule {
    pub id: Uuid,
    pub project: String,
    pub title: String,
    pub changes: Vec<Change>,
    pub series: Option<Uuid>,
    pub approved: bool,
    /// Who scheduled it, `user:…` or `token:…`, and the person behind it, as in `Principal`.
    pub author_id: String,
    pub person: Option<String>,
    pub author: String,
}

#[derive(Debug, Clone)]
pub struct Waiting {
    pub series: Option<Uuid>,
    pub changes: Vec<Change>,
}

#[derive(Debug, Serialize)]
pub struct ScheduleRecord {
    pub id: Uuid,
    pub project: String,
    pub title: String,
    pub changes: Box<serde_json::value::RawValue>,
    pub due_at: Timestamp,
    pub series: Option<Uuid>,
    pub approved: bool,
    pub author: String,
    pub status: String,
    pub outcome: Option<String>,
    pub created_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
}
