use async_trait::async_trait;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{AlertChanges, AlertRecord, Alerts, Creator, NewAlert, Result};

#[async_trait]
impl Alerts for Postgres {
    async fn alerts(&self, limit: i64) -> Result<Vec<AlertRecord>> {
        let rows = sqlx::query_as(
            "select id, kind, subject, period, amount, raised_at, acknowledged_at,
                 acknowledged_by
             from operator_alerts
             order by acknowledged_at is not null, raised_at desc, id limit $1",
        );
        Ok(rows.bind(limit).fetch_all(&self.pool).await?)
    }

    async fn organization_creators(&self, month: &str, at_least: i64) -> Result<Vec<Creator>> {
        let rows = sqlx::query_as(
            "select u.username, u.provider, c.created from organization_creations c
             join users u on u.id = c.user_id
             where c.month = $1 and c.created >= $2 order by u.username",
        );
        Ok(rows.bind(month).bind(at_least).fetch_all(&self.pool).await?)
    }

    async fn forget_old_alerts(&self) -> Result<()> {
        let delete = sqlx::query(
            "delete from operator_alerts where raised_at < now() - interval '400 days'",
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
             select $1::uuid, $2::text, $3::text, $4::text, $5::bigint
             where not exists (select 1 from operator_alerts
                 where kind = $2 and subject = $3 and period = $4)",
        );
        let insert = insert.bind(alert.id).bind(alert.kind).bind(&alert.subject);
        let insert = insert.bind(&alert.period).bind(alert.amount);
        Ok(insert.execute(&mut *self.0).await?.rows_affected() == 1)
    }

    async fn acknowledge_alert(&mut self, id: Uuid, by: &str) -> Result<bool> {
        let update = sqlx::query(
            "update operator_alerts set acknowledged_at = now(), acknowledged_by = $1
             where id = $2 and acknowledged_at is null",
        );
        Ok(update.bind(by).bind(id).execute(&mut *self.0).await?.rows_affected() == 1)
    }
}
