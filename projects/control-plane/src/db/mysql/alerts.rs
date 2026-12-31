use async_trait::async_trait;
use uuid::Uuid;

use super::{MySql, Session};
use crate::db::{AlertChanges, AlertRecord, Alerts, Creator, NewAlert, Result};

#[async_trait]
impl Alerts for MySql {
    async fn alerts(&self, limit: i64) -> Result<Vec<AlertRecord>> {
        let rows = sqlx::query_as(
            "select id, kind, subject, period, amount, raised_at, acknowledged_at,
                 acknowledged_by
             from operator_alerts
             order by acknowledged_at is not null, raised_at desc, id limit ?",
        );
        Ok(rows.bind(limit).fetch_all(&self.pool).await?)
    }

    async fn organization_creators(&self, month: &str, at_least: i64) -> Result<Vec<Creator>> {
        let rows = sqlx::query_as(
            "select u.username, u.provider, c.created from organization_creations c
             join users u on u.id = c.user_id
             where c.month = ? and c.created >= ? order by u.username",
        );
        Ok(rows.bind(month).bind(at_least).fetch_all(&self.pool).await?)
    }

    async fn forget_old_alerts(&self) -> Result<()> {
        let delete = sqlx::query(
            "delete from operator_alerts where raised_at < current_timestamp(6) - interval 400 day",
        );
        delete.execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl AlertChanges for Session {
    async fn insert_alert(&mut self, alert: &NewAlert) -> Result<bool> {
        let insert = sqlx::query(
            "insert into operator_alerts (id, kind, subject, period, amount)
             select ?, ?, ?, ?, ? from dual
             where not exists (select 1 from operator_alerts
                 where kind = ? and subject = ? and period = ?)",
        );
        let insert = insert.bind(alert.id).bind(alert.kind).bind(&alert.subject);
        let insert = insert.bind(&alert.period).bind(alert.amount);
        let insert = insert.bind(alert.kind).bind(&alert.subject).bind(&alert.period);
        Ok(insert.execute(&mut *self.0).await?.rows_affected() == 1)
    }

    async fn acknowledge_alert(&mut self, id: Uuid, by: &str) -> Result<bool> {
        let update = sqlx::query(
            "update operator_alerts set acknowledged_at = current_timestamp(6), acknowledged_by = ?
             where id = ? and acknowledged_at is null",
        );
        Ok(update.bind(by).bind(id).execute(&mut *self.0).await?.rows_affected() == 1)
    }
}
