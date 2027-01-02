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
             values ($1, $2, $3, $4, now() + make_interval(secs => $5::double precision), $6, $7,
                 $8, $9, $10)",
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
                     join organizations o on o.key = p.organization
                     where p.key = s.project and o.blocked) and due_at <= now()
                 and (s.changes::text like '%\"guarded!_rollout\"%' escape '!') = $1
                 and (s.retry_at is null or s.retry_at <= now())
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
             where project = $1 and id = $2 and status = 'waiting' and due_at <= now()
                 and (retry_at is null or retry_at <= now())
                 and not exists (select 1 from scheduled_changes e
                     where e.series = s.series and e.status = 'waiting' and e.due_at < s.due_at
                         and e.retry_at > now())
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
            "update scheduled_changes set status = $2, outcome = $3, resolved_at = now(), retry_at = null
             where id = $1 and status = 'waiting'",
        )
        .bind(id)
        .bind(status)
        .bind(outcome)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    async fn stop_series(&mut self, series: Uuid, but: Uuid, outcome: &str) -> Result<u64> {
        let done = sqlx::query(
            "update scheduled_changes set status = 'cancelled', outcome = $3, resolved_at = now(), retry_at = null
             where series = $1 and id <> $2 and status = 'waiting'",
        )
        .bind(series)
        .bind(but)
        .bind(outcome)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn count_attempt(&mut self, id: Uuid) -> Result<i64> {
        let count = sqlx::query_scalar(
            "update scheduled_changes set attempts = attempts + 1
             where id = $1 and status = 'waiting' and (retry_at is null or retry_at <= now())
             returning attempts::bigint",
        );
        Ok(count.bind(id).fetch_optional(&mut *self.0).await?.unwrap_or(0))
    }

    async fn hold_back(&mut self, id: Uuid, seconds: i64) -> Result<()> {
        sqlx::query(
            "update scheduled_changes set retry_at = now() + make_interval(secs => $2::double precision)
             where id = $1 and status = 'waiting'",
        )
        .bind(id)
        .bind(seconds)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn lateness(&mut self, id: Uuid) -> Result<i64> {
        let seconds = sqlx::query_scalar(
            "select floor(extract(epoch from clock_timestamp() - due_at))::bigint from scheduled_changes
             where id = $1",
        );
        Ok(seconds.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delay_series(&mut self, series: Uuid, but: Uuid, seconds: i64) -> Result<u64> {
        let done = sqlx::query(
            "update scheduled_changes
             set due_at = due_at + make_interval(secs => $3::double precision)
             where series = $1 and id <> $2 and status = 'waiting'",
        )
        .bind(series)
        .bind(but)
        .bind(seconds)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes
             where project = $1 and id = $2 and status in ('waiting', 'paused') for update",
        );
        Ok(row.bind(project).bind(id).fetch_optional(&mut *self.0).await?)
    }

    async fn next_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes
             where project = $1 and series = $2 and status in ('waiting', 'paused')
             order by due_at, id limit 1 for update",
        );
        Ok(row.bind(project).bind(series).fetch_optional(&mut *self.0).await?)
    }

    async fn see_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes
             where project = $1 and series = $2 and status in ('waiting', 'paused')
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
            "update scheduled_changes set status = $4, retry_at = null, attempts = 0, outcome = null
             where project = $1 and (id = $2 or series = $3) and status = $5",
        )
        .bind(project)
        .bind(id)
        .bind(series)
        .bind(to)
        .bind(from)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn note_waiting(&mut self, id: Uuid, note: &str, anew: bool) -> Result<()> {
        sqlx::query(
            "update scheduled_changes set outcome = nullif($2, ''), attempts = case when $3 then 0 else attempts end
             where id = $1 and status in ('waiting', 'paused')",
        )
        .bind(id)
        .bind(note)
        .bind(anew)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn guarded_series(&mut self) -> Result<Vec<(String, Uuid)>> {
        let rows = sqlx::query_as(
            "select distinct project, series from scheduled_changes
             where status in ('waiting', 'paused') and series is not null
                 and changes::text like '%\"guarded!_rollout\"%' escape '!'",
        );
        Ok(rows.fetch_all(&mut *self.0).await?)
    }
}
