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

    /// The one that has waited longest, when its time has come and it is not held back: of the
    /// steps that watch metrics when `guarded`, else of all others. Locks
    /// nothing: take the lock of its project before `due_schedule`, as everything else does.
    async fn next_due(&mut self, guarded: bool) -> Result<Option<NextDue>>;

    /// This one of the project, when its time has come and it is not held back. Locks it, and is
    /// nothing when another holds it. The changes of no other one are
    /// decoded, so no other one can make it fail: of earlier steps only `retry_at` is looked at.
    async fn due_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<DueSchedule>>;

    /// `applied`, `failed` or `cancelled`. Only what is waiting changes: false when it does not.
    async fn settle_schedule(
        &mut self,
        id: Uuid,
        status: &str,
        outcome: Option<&str>,
    ) -> Result<bool>;

    /// Cancels what is waiting in a series, except `but`. Returns how many.
    async fn stop_series(&mut self, series: Uuid, but: Uuid, outcome: &str) -> Result<u64>;

    /// Notes that applying it did not work, and returns how often that was. 0 when it does not
    /// wait any more, or another replica has just noted it and held it back.
    async fn count_attempt(&mut self, id: Uuid) -> Result<i64>;

    /// Nothing tries it for this long. The later steps of its series wait for it: neither
    /// `next_due` nor `due_schedule` returns one while an earlier step is held back.
    async fn hold_back(&mut self, id: Uuid, seconds: i64) -> Result<()>;

    /// How many seconds ago its time was.
    async fn lateness(&mut self, id: Uuid) -> Result<i64>;

    /// Moves the times of what waits in a series, except `but`. Returns how many.
    async fn delay_series(&mut self, series: Uuid, but: Uuid, seconds: i64) -> Result<u64>;

    /// One that has not been applied, failed or been cancelled: waiting, or paused. Locks it.
    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>>;

    /// The step of the series that is next: the one that has not been applied and is due first.
    /// Locks it.
    async fn next_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>>;

    /// As `next_step`, without locking it: for who only looks, and would otherwise be in the
    /// way of who changes the rollout.
    async fn see_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>>;

    /// Pauses this one and the steps of its series that wait, or lets them wait again, and
    /// returns how many. A pause forgets the attempts that did not work.
    async fn set_paused(
        &mut self,
        project: &str,
        id: Uuid,
        series: Option<Uuid>,
        paused: bool,
    ) -> Result<u64>;

    /// Says why one that waits or is paused has not run. With `anew`, its attempts that did not
    /// work are forgotten.
    async fn note_waiting(&mut self, id: Uuid, note: &str, anew: bool) -> Result<()>;

    /// The series with a step of a guarded rollout that waits or is paused, with their projects.
    async fn guarded_series(&mut self) -> Result<Vec<(String, Uuid)>>;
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

/// What is needed to say that a change failed, also when its changes cannot be read.
#[derive(Debug, Clone)]
pub struct NextDue {
    pub id: Uuid,
    pub project: String,
    pub series: Option<Uuid>,
    pub title: String,
    pub author: String,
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
    pub id: Uuid,
    pub series: Option<Uuid>,
    /// A second person has approved it.
    pub approved: bool,
    /// Who scheduled it, and the person behind it, as in `DueSchedule`.
    pub author_id: String,
    pub person: Option<String>,
    pub title: String,
    pub status: String,
    /// Why it has not run, when that was noted.
    pub outcome: Option<String>,
    /// As stored: another version may have written what this one cannot read, and it still has
    /// to be possible to cancel it.
    pub changes: serde_json::Value,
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
    /// The person behind the author, when it is a token, as for a change request.
    pub person: Option<String>,
    pub author: String,
    pub status: String,
    pub outcome: Option<String>,
    pub created_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
    /// When it is tried again, after it could not be applied for a passing reason.
    pub retry_at: Option<Timestamp>,
}
