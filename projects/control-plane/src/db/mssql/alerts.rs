use async_trait::async_trait;
use uuid::Uuid;

use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{AlertChanges, AlertRecord, Alerts, Creator, NewAlert, Result};

#[async_trait]
impl Alerts for SqlServer {
    async fn alerts(&self, limit: i64) -> Result<Vec<AlertRecord>> {
        sql("select top (@P1) id, kind, subject, period, amount, raised_at, acknowledged_at,
                 acknowledged_by
             from operator_alerts
             order by iif(acknowledged_at is null, 0, 1), raised_at desc, id
             option (recompile)")
        .bind(limit)
        .all(&mut self.connection().await?)
        .await
    }

    async fn organization_creators(&self, month: &str, at_least: i64) -> Result<Vec<Creator>> {
        sql("select u.username, u.provider, c.created from organization_creations c
             join users u on u.id = c.user_id
             where c.month = @P1 and c.created >= @P2 order by u.username")
        .bind(month)
        .bind(at_least)
        .all(&mut self.connection().await?)
        .await
    }

    async fn forget_old_alerts(&self) -> Result<()> {
        sql("delete from operator_alerts where raised_at < dateadd(day, -400, sysutcdatetime())")
            .run(&mut self.connection().await?)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl AlertChanges for Session {
    async fn insert_alert(&mut self, alert: &NewAlert) -> Result<bool> {
        let insert = sql("insert into operator_alerts (id, kind, subject, period, amount)
             select @P1, @P2, @P3, @P4, @P5
             where not exists (select 1 from operator_alerts
                 where kind = @P2 and subject = @P3 and period = @P4)");
        let insert = insert.bind(alert.id).bind(alert.kind).bind(alert.subject.as_str());
        let insert = insert.bind(alert.period.as_str()).bind(alert.amount);
        Ok(insert.run(&mut self.db).await? == 1)
    }

    async fn acknowledge_alert(&mut self, id: Uuid, by: &str) -> Result<bool> {
        let update = sql("update operator_alerts
             set acknowledged_at = sysutcdatetime(), acknowledged_by = @P1
             where id = @P2 and acknowledged_at is null");
        Ok(update.bind(Text(by)).bind(id).run(&mut self.db).await? == 1)
    }
}
