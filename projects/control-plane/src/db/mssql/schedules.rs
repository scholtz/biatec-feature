use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, sql};
use crate::db::{DueSchedule, NewSchedule, NextDue, Result, Schedules, Waiting};

#[async_trait]
impl Schedules for Session {
    async fn insert_schedule(&mut self, schedule: &NewSchedule<'_>) -> Result<()> {
        sql("insert into scheduled_changes (id, project, title, changes, due_at, series, approved,
                 author_id, person, author)
             values (@P1, @P2, @P3, @P4, dateadd(second, cast(@P5 as int), sysutcdatetime()), @P6,
                 @P7, @P8, @P9, @P10)")
        .bind(schedule.id)
        .bind(schedule.project)
        .bind(Text(schedule.title))
        .bind(Json(schedule.changes))
        .bind(schedule.due_in_seconds)
        .bind(schedule.series)
        .bind(schedule.approved)
        .bind(Text(schedule.author_id))
        .bind(schedule.person)
        .bind(Text(schedule.author))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn next_due(&mut self, guarded: bool) -> Result<Option<NextDue>> {
        let row = sql(
            "select top (1) s.id, s.project, s.series, s.title, s.author from scheduled_changes s
             where status = 'waiting'
                 -- Those of a blocked organization wait: blocking is undone without loss.
                 and not exists (select 1 from projects p
                     join organizations o on o.[key] = p.organization
                     where p.[key] = s.project and o.blocked = 1) and due_at <= sysutcdatetime()
                 and case when s.changes like '%\"guarded!_rollout\"%' escape '!' then 1 else 0 end = @P1
                 and (s.retry_at is null or s.retry_at <= sysutcdatetime())
                 -- The steps of a rollout keep their order, also while one is held back.
                 and not exists (select 1 from scheduled_changes e
                     where e.series = s.series and e.status = 'waiting' and e.due_at < s.due_at) order by coalesce(s.retry_at, s.due_at), s.id",
        );
        row.bind(guarded).optional(&mut self.db).await
    }

    async fn due_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<DueSchedule>> {
        let row =
            sql("select id, project, title, changes, series, approved, author_id, person, author
             from scheduled_changes s with (updlock, readpast, rowlock)
             where project = @P1 and id = @P2 and status = 'waiting' and due_at <= sysutcdatetime()
                 and (retry_at is null or retry_at <= sysutcdatetime())
                 and not exists (select 1 from scheduled_changes e
                     where e.series = s.series and e.status = 'waiting' and e.due_at < s.due_at
                         and e.retry_at > sysutcdatetime())");
        row.bind(project).bind(id).optional(&mut self.db).await
    }

    async fn settle_schedule(
        &mut self,
        id: Uuid,
        status: &str,
        outcome: Option<&str>,
    ) -> Result<bool> {
        let query = sql("update scheduled_changes
             set status = @P2, outcome = @P3, resolved_at = sysutcdatetime(), retry_at = null
             where id = @P1 and status = 'waiting'");
        Ok(query.bind(id).bind(status).bind(outcome.map(Text)).run(&mut self.db).await? > 0)
    }

    async fn stop_series(&mut self, series: Uuid, but: Uuid, outcome: &str) -> Result<u64> {
        let query = sql("update scheduled_changes
             set status = 'cancelled', outcome = @P3, resolved_at = sysutcdatetime(), retry_at = null
             where series = @P1 and id <> @P2 and status = 'waiting'");
        query.bind(series).bind(but).bind(Text(outcome)).run(&mut self.db).await
    }

    async fn count_attempt(&mut self, id: Uuid) -> Result<i64> {
        let query = sql("update scheduled_changes set attempts = attempts + 1
             output cast(inserted.attempts as bigint)
             where id = @P1 and status = 'waiting'
                 and (retry_at is null or retry_at <= sysutcdatetime())");
        Ok(query.bind(id).optional(&mut self.db).await?.unwrap_or(0))
    }

    async fn hold_back(&mut self, id: Uuid, seconds: i64) -> Result<()> {
        sql("update scheduled_changes
             set retry_at = dateadd(second, cast(@P2 as int), sysutcdatetime())
             where id = @P1 and status = 'waiting'")
        .bind(id)
        .bind(seconds)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn lateness(&mut self, id: Uuid) -> Result<i64> {
        let query = sql("select datediff_big(microsecond, due_at, sysutcdatetime()) / 1000000
             from scheduled_changes where id = @P1");
        query.bind(id).one(&mut self.db).await
    }

    async fn delay_series(&mut self, series: Uuid, but: Uuid, seconds: i64) -> Result<u64> {
        let query = sql("update scheduled_changes
             set due_at = dateadd(second, cast(@P3 as int), due_at)
             where series = @P1 and id <> @P2 and status = 'waiting'");
        query.bind(series).bind(but).bind(seconds).run(&mut self.db).await
    }

    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>> {
        let row =
            sql("select id, series, approved, author_id, person, title, status, outcome, changes from scheduled_changes with (updlock, rowlock)
             where project = @P1 and id = @P2 and status in ('waiting', 'paused')");
        row.bind(project).bind(id).optional(&mut self.db).await
    }

    async fn next_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>> {
        let row =
            sql("select top (1) id, series, approved, author_id, person, title, status, outcome, changes
             from scheduled_changes with (updlock, rowlock)
             where project = @P1 and series = @P2 and status in ('waiting', 'paused')
             order by due_at, id");
        row.bind(project).bind(series).optional(&mut self.db).await
    }

    async fn see_step(&mut self, project: &str, series: Uuid) -> Result<Option<Waiting>> {
        let row =
            sql("select top (1) id, series, approved, author_id, person, title, status, outcome, changes
             from scheduled_changes
             where project = @P1 and series = @P2 and status in ('waiting', 'paused')
             order by due_at, id");
        row.bind(project).bind(series).optional(&mut self.db).await
    }

    async fn set_paused(
        &mut self,
        project: &str,
        id: Uuid,
        series: Option<Uuid>,
        paused: bool,
    ) -> Result<u64> {
        let (to, from) = if paused { ("paused", "waiting") } else { ("waiting", "paused") };
        let query = sql("update scheduled_changes set status = @P4, retry_at = null, attempts = 0, outcome = null
             where project = @P1 and (id = @P2 or series = @P3) and status = @P5");
        query.bind(project).bind(id).bind(series).bind(to).bind(from).run(&mut self.db).await
    }

    async fn note_waiting(&mut self, id: Uuid, note: &str, anew: bool) -> Result<()> {
        sql("update scheduled_changes set outcome = nullif(@P2, ''), attempts = case when @P3 = 1 then 0 else attempts end
             where id = @P1 and status in ('waiting', 'paused')")
        .bind(id)
        .bind(Text(note))
        .bind(anew)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn guarded_series(&mut self) -> Result<Vec<(String, Uuid)>> {
        sql("select distinct project, series from scheduled_changes
             where status in ('waiting', 'paused') and series is not null
                 and changes like '%\"guarded!_rollout\"%' escape '!'")
        .all(&mut self.db)
        .await
    }
}
