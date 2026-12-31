use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{
    Attempt, Claim, NewDelivery, NewWebhook, Outbox, Result, Subscribers, Subscription, Terms,
    UnitOfWork, WebhookRecord, WebhookSettings, Webhooks,
};

#[async_trait]
impl Subscribers for Session {
    async fn subscriptions(&mut self, organization: &str) -> Result<Vec<Subscription>> {
        let rows = sql("select id, events, projects from webhooks
             where organization = @P1 and enabled = 1");
        rows.bind(organization).all(&mut self.db).await
    }

    async fn insert_delivery(&mut self, delivery: &NewDelivery<'_>) -> Result<()> {
        sql("insert into webhook_deliveries (webhook, message, event, data)
             values (@P1, @P2, @P3, @P4)")
        .bind(delivery.webhook)
        .bind(delivery.message)
        .bind(delivery.event)
        .bind(Json(delivery.data))
        .run(&mut self.db)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl Webhooks for Session {
    async fn insert_webhook(&mut self, webhook: &NewWebhook<'_>) -> Result<()> {
        sql("insert into webhooks (id, organization, name, url, events, projects, enabled, secret,
                 created_by)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9)")
        .bind(webhook.id)
        .bind(webhook.organization)
        .bind(Text(webhook.settings.name))
        .bind(Text(webhook.settings.url))
        .bind(Json(webhook.settings.events))
        .bind(Json(webhook.settings.projects))
        .bind(webhook.settings.enabled)
        .bind(webhook.secret)
        .bind(Text(webhook.created_by))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn webhook(&mut self, organization: &str, id: Uuid) -> Result<WebhookRecord> {
        let row = sql("select id, name, url, events, projects, enabled, failing_since, created_by,
                 created_at
             from webhooks with (updlock, rowlock) where id = @P2 and organization = @P1");
        row.bind(organization).bind(id).one(&mut self.db).await
    }

    async fn update_webhook(&mut self, id: Uuid, webhook: &WebhookSettings<'_>) -> Result<()> {
        self.db.patient = true;
        sql("update webhooks set name = @P2, url = @P3, events = @P4, projects = @P5,
                 enabled = @P6, lease = null, free_at = sysutcdatetime(), failures = 0,
                 failing_since = null
             where id = @P1")
        .bind(id)
        .bind(Text(webhook.name))
        .bind(Text(webhook.url))
        .bind(Json(webhook.events))
        .bind(Json(webhook.projects))
        .bind(webhook.enabled)
        .run(&mut self.db)
        .await?;
        let query = sql("update webhook_deliveries set next_at = sysutcdatetime()
             where webhook = @P1 and next_at is not null");
        query.bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn delete_webhook(&mut self, id: Uuid) -> Result<()> {
        self.db.patient = true;
        for query in [
            "delete from webhooks where id = @P1",
            "delete from webhook_deliveries where webhook = @P1",
        ] {
            sql(query).bind(id).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn disable_webhook(&mut self, id: Uuid) -> Result<()> {
        let query = sql("update webhooks set enabled = 0, lease = null,
             failing_since = coalesce(failing_since, sysutcdatetime()) where id = @P1");
        query.bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn drop_deliveries(&mut self, webhook: Uuid) -> Result<()> {
        self.db.patient = true;
        let query = sql("update webhook_deliveries set next_at = null
             where webhook = @P1 and next_at is not null");
        query.bind(webhook).run(&mut self.db).await?;
        Ok(())
    }

    async fn send_first(&mut self, webhook: Uuid, message: Uuid) -> Result<()> {
        // Longer than any message is kept.
        let query =
            sql("update webhooks set free_at = sysutcdatetime() where id = @P1 and lease is null");
        query.bind(webhook).run(&mut self.db).await?;
        let query = sql("update webhook_deliveries set next_at = dateadd(day, -30, created_at)
             where webhook = @P1 and message = @P2");
        query.bind(webhook).bind(message).run(&mut self.db).await?;
        Ok(())
    }

    async fn settle(&mut self, claim: &Claim, attempt: &Attempt) -> Result<bool> {
        let settled = sql("update webhooks set lease = null,
                 free_at = dateadd(second, @P3, sysutcdatetime()),
                 failures = iif(@P4 = 1, 0, failures + 1),
                 failing_since = iif(@P4 = 1, null, coalesce(failing_since, sysutcdatetime()))
             where id = @P1 and lease = @P2")
        .bind(claim.webhook)
        .bind(claim.lease)
        .bind(attempt.pause.as_secs() as i32)
        .bind(attempt.delivered)
        .run(&mut self.db)
        .await?;
        if settled == 0 {
            return Ok(false);
        }
        sql("update webhook_deliveries set delivered = @P2, status = @P3, problem = @P4,
                 next_at = dateadd(second, @P5, sysutcdatetime())
             where id = @P1")
        .bind(claim.delivery)
        .bind(attempt.delivered)
        .bind(attempt.status.map(i32::from))
        .bind(attempt.problem)
        .bind(attempt.again_in.map(|again| again.as_secs() as i32))
        .run(&mut self.db)
        .await?;
        if attempt.again_in.is_none() {
            let quiet = sql("update webhooks set failures = 0, failing_since = null
                 where id = @P1 and not exists (select 1 from webhook_deliveries
                                               where webhook = webhooks.id and next_at is not null)");
            quiet.bind(claim.webhook).run(&mut self.db).await?;
        }
        Ok(true)
    }
}

#[async_trait]
impl Outbox for SqlServer {
    async fn claim(&self, terms: &Terms<'_>) -> Result<Option<Claim>> {
        // The columns have fewer decimals than the clock, so what they store is rounded, and can
        // be later than a clock that moves only every few milliseconds. "Now" is rounded too.
        let waiting = sql("select top (1) id from webhooks w with (updlock, rowlock, readpast)
             where enabled = 1 and free_at <= cast(sysutcdatetime() as datetime2(6))
                 and exists (select 1 from webhook_deliveries
                             where webhook = w.id
                                 and next_at <= cast(sysutcdatetime() as datetime2(6)))
                 and not exists (select 1 from organizations
                                 where [key] = w.organization and blocked = 1)
                 and w.organization not in (select value collate Latin1_General_100_BIN2
                                            from openjson(@P1))
             order by free_at");
        let mut tx = self.session().await?;
        let waiting = waiting.bind(Json(terms.without)).optional::<Uuid>(&mut tx.db).await?;
        let Some(webhook) = waiting else { return Ok(None) };
        let query = sql("update webhooks set lease = @P2,
                 free_at = dateadd(second, @P3, sysutcdatetime()) where id = @P1");
        let query = query.bind(webhook).bind(Uuid::new_v4()).bind(terms.lease.as_secs() as i32);
        query.run(&mut tx.db).await?;
        let next = sql("select top (1) id from webhook_deliveries
             where webhook = @P1 and next_at <= cast(sysutcdatetime() as datetime2(6))
             order by next_at, id");
        let next = next.bind(webhook).optional::<i64>(&mut tx.db).await?;
        let Some(delivery) = next else { return Ok(None) };
        let query = sql("update webhook_deliveries
             set attempts = attempts + 1, sent_at = sysutcdatetime() where id = @P1");
        query.bind(delivery).run(&mut tx.db).await?;
        let claim = sql(
            "select w.lease, w.id as webhook, w.organization, w.name, w.url, w.secret, w.failures,
                 cast(iif(w.failing_since < dateadd(day, -@P2, sysutcdatetime()), 1, 0) as bit)
                     as failing_long,
                 d.id as delivery, d.message, d.event, d.data, d.created_at, d.attempts,
                 cast(iif(d.created_at <= dateadd(day, -@P2, cast(sysutcdatetime() as datetime2(6))), 1, 0)
                     as bit) as old
             from webhook_deliveries d join webhooks w on w.id = d.webhook where d.id = @P1",
        );
        let claim = claim.bind(delivery).bind(terms.patience_days).optional(&mut tx.db).await?;
        tx.commit().await?;
        Ok(claim)
    }
}
