use async_trait::async_trait;
use uuid::Uuid;

use super::{MySql, Session};
use crate::db::{
    ExportedEvaluation, ExportedEvent, ExportedExposure, Result, WarehouseChanges, WarehouseRecord,
    WarehouseSettings, Warehouses,
};

#[async_trait]
impl Warehouses for MySql {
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
            "update warehouses set lease_until = ?, holder = ? where id = ? and lease_until <= ?",
        );
        Ok(claim
            .bind(until)
            .bind(holder)
            .bind(id)
            .bind(now)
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
            "update warehouses set exported_through = ?, lease_until = ?
             where id = ? and holder = ?
                 and organization not in (select `key` from organizations where blocked)",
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
            "update warehouses set exported_through = ?, problem = ?, lease_until = ?, holder = ''
             where id = ? and holder = ?",
        );
        update
            .bind(through)
            .bind(problem)
            .bind(retry_at)
            .bind(id)
            .bind(holder)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn resume_warehouse(&self, id: Uuid) -> Result<()> {
        let resume = sqlx::query(
            "update warehouses set lease_until = 0, problem = '' where id = ? and holder = ''",
        );
        resume.bind(id).execute(&self.pool).await?;
        Ok(())
    }

    async fn mark_multiple(&self, organization: &str) -> Result<()> {
        // In parts, so that what edges report does not wait for long.
        loop {
            let mark = sqlx::query(
                "update exposures x set x.multiple_since = now(6)
             where x.multiple_since is null and x.multiple
                 and x.experiment in (select e.id from experiments e
                     join projects p on p.`key` = e.project where p.organization = ?) limit 2000",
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
            "select e.project, e.environment, e.`key` as experiment, bin_to_uuid(e.id) as experiment_id, e.flag, x.unit, x.variant, x.multiple,
                 x.first_at as at
             from exposures x
             join experiments e on e.id = x.experiment
             join projects p on p.`key` = e.project
             where p.organization = ? and e.guard_series is null and (x.first_at >= cast(? as date) and x.first_at < date_add(cast(? as date), interval 1 day)
                 or x.multiple_since >= cast(? as date) and x.multiple_since < date_add(cast(? as date), interval 1 day)
                     and x.first_at >= cast(? as date) and x.first_at < cast(? as date))
             order by x.experiment, x.unit limit ? offset ?",
        );
        Ok(rows
            .bind(organization)
            .bind(day)
            .bind(day)
            .bind(day)
            .bind(day)
            .bind(since)
            .bind(day)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?)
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
             join projects p on p.`key` = m.project
             where p.organization = ? and m.at >= cast(? as date) and m.at < date_add(cast(? as date), interval 1 day)
             order by m.project, m.environment, m.name, m.unit, m.at, m.value, m.fields limit ? offset ?",
        );
        Ok(rows
            .bind(organization)
            .bind(day)
            .bind(day)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?)
    }

    async fn exported_evaluations(
        &self,
        organization: &str,
        day: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ExportedEvaluation>> {
        let rows = sqlx::query_as(
            "select u.project, u.environment, u.flag, u.variant, cast(u.day as char) as day, u.count
             from `usage` u
             join projects p on p.`key` = u.project
             where p.organization = ? and u.day = cast(? as date)
             order by u.project, u.environment, u.flag, u.variant limit ? offset ?",
        );
        Ok(rows.bind(organization).bind(day).bind(limit).bind(offset).fetch_all(&self.pool).await?)
    }
}

#[async_trait]
impl WarehouseChanges for Session {
    async fn save_warehouse(&mut self, warehouse: &WarehouseSettings<'_>) -> Result<()> {
        let insert = sqlx::query(
            "insert into warehouses (id, organization, kind, settings, secret, first_day)
             values (?, ?, ?, ?, ?, ?)
             as new on duplicate key update settings = new.settings, secret = new.secret,
                 problem = '', lease_until = 0, holder = ''",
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
        let delete = sqlx::query("delete from warehouses where organization = ? and kind = ?");
        Ok(delete.bind(organization).bind(kind).execute(&mut *self.0).await?.rows_affected() > 0)
    }
}
