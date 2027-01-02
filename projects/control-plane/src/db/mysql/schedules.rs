use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::Session;
use crate::db::{DueSchedule, NewSchedule, NextDue, Result, Schedules, Waiting};

#[async_trait]
impl Schedules for Session {
    async fn insert_schedule(&mut self, schedule: &NewSchedule<'_>) -> Result<()> {
        sqlx::query(
            "insert into scheduled_changes (id, project, title, changes, due_at, series, approved,
                 author_id, person, author)
             values (?, ?, ?, ?, now(6) + interval ? second, ?, ?, ?, ?, ?)",
        )
        .bind(schedule.id)
        .bind(schedule.project)
        .bind(schedule.title)
        .bind(Json(schedule.changes))
        .bind(schedule.due_in_seconds)
        .bind(schedule.series)
        .bind(schedule.approved)
        .bind(schedule.author_id)
        .bind(schedule.person)
        .bind(schedule.author)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn next_due(&mut self, guarded: bool) -> Result<Option<NextDue>> {
        let row = sqlx::query_as(
            "select s.id, s.project, s.series, s.title, s.author from scheduled_changes s where status = 'waiting'
                 -- Those of a blocked organization wait: blocking is undone without loss.
                 and not exists (select 1 from projects p
                     join organizations o on o.`key` = p.organization
                     where p.`key` = s.project and o.blocked) and due_at <= now(6)
                 and (cast(s.changes as char) like '%\"guarded!_rollout\"%' escape '!') = ?
                 and (s.retry_at is null or s.retry_at <= now(6))
                 -- The steps of a rollout keep their order, also while one is held back.
                 and not exists (select 1 from scheduled_changes e
                     where e.series = s.series and e.status = 'waiting' and e.due_at < s.due_at)
             order by coalesce(s.retry_at, s.due_at), s.id limit 1",
        );
        Ok(row.bind(guarded).fetch_optional(&mut *self.0).await?)
    }

    async fn due_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<DueSchedule>> {
        let row = sqlx::query_as(
            "select id, project, title, changes, series, approved, author_id, person, author
             from scheduled_changes s
             where project = ? and id = ? and status = 'waiting' and due_at <= now(6)
                 and (retry_at is null or retry_at <= now(6))
                 and not exists (select 1 from scheduled_changes e
                     where e.series = s.series and e.status = 'waiting' and e.due_at < s.due_at
                         and e.retry_at > now(6))
             for update skip locked",
        );
        Ok(row.bind(project).bind(id).fetch_optional(&mut *self.0).await?)
    }

    async fn settle_schedule(
        &mut self,
        id: Uuid,
        status: &str,
        outcome: Option<&str>,
    ) -> Result<bool> {
        let done = sqlx::query(
            "update scheduled_changes set status = ?, outcome = ?, resolved_at = now(6), retry_at = null
             where id = ? and status = 'waiting'",
        )
        .bind(status)
        .bind(outcome)
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    async fn stop_series(&mut self, series: Uuid, but: Uuid, outcome: &str) -> Result<u64> {
        let done = sqlx::query(
            "update scheduled_changes set status = 'cancelled', outcome = ?, resolved_at = now(6), retry_at = null
             where series = ? and id <> ? and status = 'waiting'",
        )
        .bind(outcome)
        .bind(series)
        .bind(but)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn count_attempt(&mut self, id: Uuid) -> Result<i64> {
        let done = sqlx::query(
            "update scheduled_changes set attempts = attempts + 1
             where id = ? and status = 'waiting' and (retry_at is null or retry_at <= now(6))",
        )
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(0);
        }
        let count = sqlx::query_scalar(
            "select cast(attempts as signed) from scheduled_changes where id = ?",
        );
        Ok(count.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn hold_back(&mut self, id: Uuid, seconds: i64) -> Result<()> {
        sqlx::query(
            "update scheduled_changes set retry_at = now(6) + interval ? second
             where id = ? and status = 'waiting'",
        )
        .bind(seconds)
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn lateness(&mut self, id: Uuid) -> Result<i64> {
        let seconds = sqlx::query_scalar(
            "select timestampdiff(second, due_at, now(6)) from scheduled_changes where id = ?",
        );
        Ok(seconds.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delay_series(&mut self, series: Uuid, but: Uuid, seconds: i64) -> Result<u64> {
        let done = sqlx::query(
            "update scheduled_changes set due_at = due_at + interval ? second
             where series = ? and id <> ? and status = 'waiting'",
        )
        .bind(seconds)
        .bind(series)
        .bind(but)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes
             where project = ? and id = ? and status in ('waiting', 'paused') for update",
        );
        Ok(row.bind(project).bind(id).fetch_optional(&mut *self.0).await?)
    }

    async fn next_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes
             where project = ? and series = ? and status in ('waiting', 'paused')
             order by due_at, id limit 1 for update",
        );
        Ok(row.bind(project).bind(series).fetch_optional(&mut *self.0).await?)
    }

    async fn see_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes
             where project = ? and series = ? and status in ('waiting', 'paused')
             order by due_at, id limit 1",
        );
        Ok(row.bind(project).bind(series).fetch_optional(&mut *self.0).await?)
    }

    async fn set_paused(
        &mut self,
        project: &str,
        id: Uuid,
        series: Option<Uuid>,
        paused: bool,
    ) -> Result<u64> {
        let (to, from) = if paused { ("paused", "waiting") } else { ("waiting", "paused") };
        let done = sqlx::query(
            "update scheduled_changes set status = ?, retry_at = null, attempts = 0, outcome = null
             where project = ? and (id = ? or series = ?) and status = ?",
        )
        .bind(to)
        .bind(project)
        .bind(id)
        .bind(series)
        .bind(from)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn note_waiting(&mut self, id: Uuid, note: &str, anew: bool) -> Result<()> {
        sqlx::query(
            "update scheduled_changes set outcome = nullif(?, ''), attempts = case when ? then 0 else attempts end
             where id = ? and status in ('waiting', 'paused')",
        )
        .bind(note)
        .bind(anew)
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn guarded_series(&mut self) -> Result<Vec<(String, Uuid)>> {
        let rows = sqlx::query_as(
            "select distinct project, series from scheduled_changes
             where status in ('waiting', 'paused') and series is not null
                 and cast(changes as char) like '%\"guarded!_rollout\"%' escape '!'",
        );
        Ok(rows.fetch_all(&mut *self.0).await?)
    }
}
