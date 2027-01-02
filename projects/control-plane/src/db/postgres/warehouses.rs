use async_trait::async_trait;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{
    ExportedEvaluation, ExportedEvent, ExportedExposure, Result, WarehouseChanges, WarehouseRecord,
    WarehouseSettings, Warehouses,
};

#[async_trait]
impl Warehouses for Postgres {
    async fn warehouses(&self) -> Result<Vec<WarehouseRecord>> {
        let rows = sqlx::query_as(
            "select id, organization, kind, settings, secret, first_day, exported_through,
             problem
             from warehouses order by organization, kind",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn claim_warehouse(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool> {
        let claim = sqlx::query(
            "update warehouses set lease_until = $1, holder = $4 where id = $2 and lease_until <= $3",
        );
        Ok(claim
            .bind(until)
            .bind(id)
            .bind(now)
            .bind(holder)
            .execute(&self.pool)
            .await?
            .rows_affected()
            == 1)
    }

    async fn hold_warehouse(
        &self,
        id: Uuid,
        holder: &str,
        until: i64,
        through: &str,
    ) -> Result<bool> {
        let hold = sqlx::query(
            "update warehouses set exported_through = $1, lease_until = $2
             where id = $3 and holder = $4
                 and organization not in (select key from organizations where blocked)",
        );
        let hold = hold.bind(through).bind(until).bind(id).bind(holder);
        Ok(hold.execute(&self.pool).await?.rows_affected() == 1)
    }

    async fn settle_warehouse(
        &self,
        id: Uuid,
        holder: &str,
        through: &str,
        problem: &str,
        retry_at: i64,
    ) -> Result<()> {
        let update = sqlx::query(
            "update warehouses set exported_through = $1, problem = $2, lease_until = $5, holder = ''
             where id = $3 and holder = $4",
        );
        update
            .bind(through)
            .bind(problem)
            .bind(id)
            .bind(holder)
            .bind(retry_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn resume_warehouse(&self, id: Uuid) -> Result<()> {
        let resume = sqlx::query(
            "update warehouses set lease_until = 0, problem = '' where id = $1 and holder = ''",
        );
        resume.bind(id).execute(&self.pool).await?;
        Ok(())
    }

    async fn mark_multiple(&self, organization: &str) -> Result<()> {
        // In parts, and without the rows that a report holds: waiting for them in another order
        // than it could end in a deadlock. They are marked the next time.
        loop {
            let mark = sqlx::query(
                "update exposures set multiple_since = now()
             where (experiment, unit) in (
                 select x.experiment, x.unit from exposures x
                 where x.multiple_since is null and x.multiple
                     and x.experiment in (select e.id from experiments e
                         join projects p on p.key = e.project where p.organization = $1)
                 order by x.experiment, x.unit limit 2000 for update skip locked)",
            );
            if mark.bind(organization).execute(&self.pool).await?.rows_affected() < 2000 {
                break;
            }
        }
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
        let rows = sqlx::query_as(
            "select e.project, e.environment, e.key as experiment, e.id::text as experiment_id, e.flag, x.unit, x.variant, x.multiple,
                 x.first_at as at
             from exposures x
             join experiments e on e.id = x.experiment
             join projects p on p.key = e.project
             where p.organization = $1 and e.guard_series is null and (x.first_at >= ($2::date)::timestamp at time zone 'UTC' and x.first_at < ($2::date + 1)::timestamp at time zone 'UTC'
                 or x.multiple_since >= ($2::date)::timestamp at time zone 'UTC' and x.multiple_since < ($2::date + 1)::timestamp at time zone 'UTC'
                     and x.first_at >= ($5::date)::timestamp at time zone 'UTC' and x.first_at < ($2::date)::timestamp at time zone 'UTC')
             order by x.experiment, x.unit limit $4 offset $3",
        );
        let rows = rows.bind(organization).bind(day).bind(offset).bind(limit).bind(since);
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn exported_events(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvent>> {
        let rows = sqlx::query_as(
            "select m.project, m.environment, m.name, m.unit, m.value, m.at, m.fields
             from metric_events m
             join projects p on p.key = m.project
             where p.organization = $1 and m.at >= ($2::date)::timestamp at time zone 'UTC' and m.at < ($2::date + 1)::timestamp at time zone 'UTC'
             order by m.project, m.environment, m.name, m.unit, m.at, m.value, m.fields limit $4 offset $3",
        );
        Ok(rows.bind(organization).bind(day).bind(offset).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn exported_evaluations(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvaluation>> {
        let rows = sqlx::query_as(
            "select u.project, u.environment, u.flag, u.variant, u.day::text as day, u.count
             from usage u
             join projects p on p.key = u.project
             where p.organization = $1 and u.day = $2::date
             order by u.project, u.environment, u.flag, u.variant limit $4 offset $3",
        );
        Ok(rows.bind(organization).bind(day).bind(offset).bind(limit).fetch_all(&self.pool).await?)
    }
}

#[async_trait]
impl WarehouseChanges for Session {
    async fn save_warehouse(&mut self, warehouse: &WarehouseSettings<'_>) -> Result<()> {
        let insert = sqlx::query(
            "insert into warehouses (id, organization, kind, settings, secret, first_day)
             values ($1, $2, $3, $4, $5, $6)
             on conflict (organization, kind) do update set settings = excluded.settings,
                 secret = excluded.secret, problem = '', lease_until = 0, holder = ''",
        );
        let insert = insert.bind(warehouse.id).bind(warehouse.organization).bind(warehouse.kind);
        insert
            .bind(warehouse.settings)
            .bind(warehouse.secret)
            .bind(warehouse.first_day)
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    async fn delete_warehouse(&mut self, organization: &str, kind: &str) -> Result<bool> {
        let delete = sqlx::query("delete from warehouses where organization = $1 and kind = $2");
        Ok(delete.bind(organization).bind(kind).execute(&mut *self.0).await?.rows_affected() > 0)
    }
}
