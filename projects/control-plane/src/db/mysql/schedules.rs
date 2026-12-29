use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::Session;
use crate::db::{DueSchedule, NewSchedule, Result, Schedules, Waiting};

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

    async fn due_project(&mut self) -> Result<Option<String>> {
        let row = sqlx::query_scalar(
            "select s.project from scheduled_changes s where status = 'waiting'
                 -- Those of a blocked organization wait: blocking is undone without loss.
                 and not exists (select 1 from projects p
                     join organizations o on o.`key` = p.organization
                     where p.`key` = s.project and o.blocked) and due_at <= now(6)
             order by due_at, id limit 1",
        );
        Ok(row.fetch_optional(&mut *self.0).await?)
    }

    async fn due_schedule(&mut self, project: &str) -> Result<Option<DueSchedule>> {
        let row = sqlx::query_as(
            "select id, project, title, changes, series, approved, author_id, person, author
             from scheduled_changes
             where project = ? and status = 'waiting' and due_at <= now(6)
             order by due_at, id limit 1 for update skip locked",
        );
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?)
    }

    async fn settle_schedule(
        &mut self,
        id: Uuid,
        status: &str,
        outcome: Option<&str>,
    ) -> Result<bool> {
        let done = sqlx::query(
            "update scheduled_changes set status = ?, outcome = ?, resolved_at = now(6)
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
            "update scheduled_changes set status = 'cancelled', outcome = ?, resolved_at = now(6)
             where series = ? and id <> ? and status = 'waiting'",
        )
        .bind(outcome)
        .bind(series)
        .bind(but)
        .execute(&mut *self.0)
        .await?;
        Ok(done.rows_affected())
    }

    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>> {
        let row = sqlx::query_as(
            "select series, changes from scheduled_changes
             where project = ? and id = ? and status = 'waiting' for update",
        );
        Ok(row.bind(project).bind(id).fetch_optional(&mut *self.0).await?)
    }
}
