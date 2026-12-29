use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, sql};
use crate::db::{DueSchedule, NewSchedule, Result, Schedules, Waiting};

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

    async fn due_project(&mut self) -> Result<Option<String>> {
        let row = sql("select top (1) s.project from scheduled_changes s
             where status = 'waiting'
                 -- Those of a blocked organization wait: blocking is undone without loss.
                 and not exists (select 1 from projects p
                     join organizations o on o.[key] = p.organization
                     where p.[key] = s.project and o.blocked = 1) and due_at <= sysutcdatetime() order by due_at, id");
        row.optional(&mut self.db).await
    }

    async fn due_schedule(&mut self, project: &str) -> Result<Option<DueSchedule>> {
        let row = sql("select top (1) id, project, title, changes, series, approved, author_id, person, author
             from scheduled_changes with (updlock, readpast, rowlock)
             where project = @P1 and status = 'waiting' and due_at <= sysutcdatetime()
             order by due_at, id");
        row.bind(project).optional(&mut self.db).await
    }

    async fn settle_schedule(
        &mut self,
        id: Uuid,
        status: &str,
        outcome: Option<&str>,
    ) -> Result<bool> {
        let query = sql("update scheduled_changes
             set status = @P2, outcome = @P3, resolved_at = sysutcdatetime()
             where id = @P1 and status = 'waiting'");
        Ok(query.bind(id).bind(status).bind(outcome.map(Text)).run(&mut self.db).await? > 0)
    }

    async fn stop_series(&mut self, series: Uuid, but: Uuid, outcome: &str) -> Result<u64> {
        let query = sql("update scheduled_changes
             set status = 'cancelled', outcome = @P3, resolved_at = sysutcdatetime()
             where series = @P1 and id <> @P2 and status = 'waiting'");
        query.bind(series).bind(but).bind(Text(outcome)).run(&mut self.db).await
    }

    async fn waiting_schedule(&mut self, project: &str, id: Uuid) -> Result<Option<Waiting>> {
        let row = sql("select series, changes from scheduled_changes with (updlock, rowlock)
             where project = @P1 and id = @P2 and status = 'waiting'");
        row.bind(project).bind(id).optional(&mut self.db).await
    }
}
