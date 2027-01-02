use async_trait::async_trait;
use uuid::Uuid;

use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{
    ExportedEvaluation, ExportedEvent, ExportedExposure, Result, WarehouseChanges, WarehouseRecord,
    WarehouseSettings, Warehouses,
};

#[async_trait]
impl Warehouses for SqlServer {
    async fn warehouses(&self) -> Result<Vec<WarehouseRecord>> {
        sql("select id, organization, kind, settings, secret, first_day, exported_through,
             problem
             from warehouses order by organization, kind")
        .all(&mut self.connection().await?)
        .await
    }

    async fn claim_warehouse(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool> {
        let claim = sql("update warehouses set lease_until = @P1, holder = @P4
             where id = @P2 and lease_until <= @P3");
        let claim = claim.bind(until).bind(id).bind(now).bind(holder);
        Ok(claim.run(&mut self.connection().await?).await? == 1)
    }

    async fn hold_warehouse(
        &self,
        id: Uuid,
        holder: &str,
        until: i64,
        through: &str,
    ) -> Result<bool> {
        let hold = sql("update warehouses set exported_through = @P1, lease_until = @P2
             where id = @P3 and holder = @P4
                 and organization not in (select [key] from organizations where blocked = 1)");
        let hold = hold.bind(through).bind(until).bind(id).bind(holder);
        Ok(hold.run(&mut self.connection().await?).await? == 1)
    }

    async fn settle_warehouse(
        &self,
        id: Uuid,
        holder: &str,
        through: &str,
        problem: &str,
        retry_at: i64,
    ) -> Result<()> {
        sql("update warehouses set exported_through = @P1, problem = @P2, lease_until = @P5, holder = ''
             where id = @P3 and holder = @P4")
        .bind(through)
        .bind(Text(problem))
        .bind(id)
        .bind(holder)
        .bind(retry_at)
        .run(&mut self.connection().await?)
        .await?;
        Ok(())
    }

    async fn resume_warehouse(&self, id: Uuid) -> Result<()> {
        let resume = sql(
            "update warehouses set lease_until = 0, problem = '' where id = @P1 and holder = ''",
        );
        resume.bind(id).run(&mut self.connection().await?).await?;
        Ok(())
    }

    async fn mark_multiple(&self, organization: &str) -> Result<()> {
        // In parts, as what is removed: a large change would lock the whole table.
        self.remove_all(|| {
            sql("update top (2000) x set multiple_since = sysutcdatetime() from exposures x
                 where x.multiple_since is null and x.multiple = 1
                     and x.experiment in (select e.id from experiments e
                         join projects p on p.[key] = e.project where p.organization = @P1)")
            .bind(organization)
        })
        .await?;
        Ok(())
    }

    async fn exported_exposures(
        &self,
        organization: &str,
        since: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedExposure>> {
        sql("select e.project, e.environment, e.[key] as experiment, lower(convert(varchar(36), e.id)) as experiment_id, e.flag, x.unit, x.variant, x.multiple,
                 x.first_at as at
             from exposures x
             join experiments e on e.id = x.experiment
             join projects p on p.[key] = e.project
             where p.organization = @P1 and e.guard_series is null and (x.first_at >= cast(cast(@P2 as date) as datetime2(6)) and x.first_at < dateadd(day, 1, cast(cast(@P2 as date) as datetime2(6)))
                 or x.multiple_since >= cast(cast(@P2 as date) as datetime2(6)) and x.multiple_since < dateadd(day, 1, cast(cast(@P2 as date) as datetime2(6)))
                     and x.first_at >= cast(cast(@P5 as date) as datetime2(6)) and x.first_at < cast(cast(@P2 as date) as datetime2(6)))
             order by x.experiment, x.unit offset @P3 rows fetch next @P4 rows only option (recompile)")
        .bind(organization)
        .bind(day)
        .bind(offset)
        .bind(limit)
        .bind(since)
        .all(&mut self.connection().await?)
        .await
    }

    async fn exported_events(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvent>> {
        sql("select m.project, m.environment, m.name, m.unit, m.value, m.at, m.fields
             from metric_events m
             join projects p on p.[key] = m.project
             where p.organization = @P1 and m.at >= cast(cast(@P2 as date) as datetime2(6)) and m.at < dateadd(day, 1, cast(cast(@P2 as date) as datetime2(6)))
             order by m.project, m.environment, m.name, m.unit, m.at, m.value, m.fields offset @P3 rows fetch next @P4 rows only option (recompile)")
        .bind(organization)
        .bind(day)
        .bind(offset)
        .bind(limit)
        .all(&mut self.connection().await?)
        .await
    }

    async fn exported_evaluations(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvaluation>> {
        sql("select u.project, u.environment, u.flag, u.variant, convert(nchar(10), u.day, 23) as day, u.count
             from usage u
             join projects p on p.[key] = u.project
             where p.organization = @P1 and u.day = cast(@P2 as date)
             order by u.project, u.environment, u.flag, u.variant offset @P3 rows fetch next @P4 rows only option (recompile)")
        .bind(organization)
        .bind(day)
        .bind(offset)
        .bind(limit)
        .all(&mut self.connection().await?)
        .await
    }
}

#[async_trait]
impl WarehouseChanges for Session {
    async fn save_warehouse(&mut self, warehouse: &WarehouseSettings<'_>) -> Result<()> {
        sql("merge warehouses with (holdlock) as t
             using (select @P2 as organization, @P3 as kind) as s
             on t.organization = s.organization and t.kind = s.kind
             when matched then update set settings = @P4, secret = @P5, problem = '', lease_until = 0, holder = ''
             when not matched then insert (id, organization, kind, settings, secret, first_day)
                 values (@P1, @P2, @P3, @P4, @P5, @P6);")
        .bind(warehouse.id)
        .bind(warehouse.organization)
        .bind(warehouse.kind)
        .bind(Text(warehouse.settings))
        .bind(Text(warehouse.secret))
        .bind(warehouse.first_day)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_warehouse(&mut self, organization: &str, kind: &str) -> Result<bool> {
        let delete = sql("delete from warehouses where organization = @P1 and kind = @P2");
        let delete = delete.bind(organization).bind(kind);
        Ok(delete.run(&mut self.db).await? > 0)
    }
}
