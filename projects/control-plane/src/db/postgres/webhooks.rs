use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{
    Attempt, Claim, NewDelivery, NewWebhook, Outbox, Result, Subscribers, Subscription, Terms,
    WebhookRecord, WebhookSettings, Webhooks,
};

#[async_trait]
impl Subscribers for Session {
    async fn subscriptions(&mut self, organization: &str) -> Result<Vec<Subscription>> {
        let rows = sqlx::query_as(
            "select id, events, projects from webhooks where organization = $1 and enabled",
        );
        Ok(rows.bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn insert_delivery(&mut self, delivery: &NewDelivery<'_>) -> Result<()> {
        sqlx::query(
            "insert into webhook_deliveries (webhook, message, event, data) values ($1, $2, $3, $4)",
        )
        .bind(delivery.webhook)
        .bind(delivery.message)
        .bind(delivery.event)
        .bind(Json(delivery.data))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl Webhooks for Session {
    async fn insert_webhook(&mut self, webhook: &NewWebhook<'_>) -> Result<()> {
        sqlx::query(
            "insert into webhooks (id, organization, name, url, events, projects, enabled, secret,
                 created_by)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(webhook.id)
        .bind(webhook.organization)
        .bind(webhook.settings.name)
        .bind(webhook.settings.url)
        .bind(webhook.settings.events)
        .bind(webhook.settings.projects)
        .bind(webhook.settings.enabled)
        .bind(webhook.secret)
        .bind(webhook.created_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn webhook(&mut self, organization: &str, id: Uuid) -> Result<WebhookRecord> {
        let row = sqlx::query_as(
            "select id, name, url, events, projects, enabled, failing_since, created_by, created_at
             from webhooks where organization = $1 and id = $2 for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn update_webhook(&mut self, id: Uuid, webhook: &WebhookSettings<'_>) -> Result<()> {
        sqlx::query(
            "update webhooks set name = $2, url = $3, events = $4, projects = $5, enabled = $6,
                 lease = null, free_at = now(), failures = 0, failing_since = null
             where id = $1",
        )
        .bind(id)
        .bind(webhook.name)
        .bind(webhook.url)
        .bind(webhook.events)
        .bind(webhook.projects)
        .bind(webhook.enabled)
        .execute(&mut *self.0)
        .await?;
        let query = sqlx::query(
            "update webhook_deliveries set next_at = now()
             where webhook = $1 and next_at is not null",
        );
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn delete_webhook(&mut self, id: Uuid) -> Result<()> {
        for query in [
            "delete from webhooks where id = $1",
            "delete from webhook_deliveries where webhook = $1",
        ] {
            sqlx::query(query).bind(id).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn disable_webhook(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("update webhooks set enabled = false, lease = null where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn drop_deliveries(&mut self, webhook: Uuid) -> Result<()> {
        let query = sqlx::query(
            "update webhook_deliveries set next_at = null
             where webhook = $1 and next_at is not null",
        );
        query.bind(webhook).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn send_first(&mut self, webhook: Uuid, message: Uuid) -> Result<()> {
        // Longer than any message is kept.
        let query = "update webhooks set free_at = now() where id = $1 and lease is null";
        sqlx::query(query).bind(webhook).execute(&mut *self.0).await?;
        let query = sqlx::query(
            "update webhook_deliveries set next_at = created_at - interval '30 days'
             where webhook = $1 and message = $2",
        );
        query.bind(webhook).bind(message).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn settle(&mut self, claim: &Claim, attempt: &Attempt) -> Result<bool> {
        let settled = sqlx::query(
            "update webhooks set lease = null, free_at = now() + make_interval(secs => $3),
                 failures = case when $4 then 0 else failures + 1 end,
                 failing_since = case when $4 then null else coalesce(failing_since, now()) end
             where id = $1 and lease = $2",
        )
        .bind(claim.webhook)
        .bind(claim.lease)
        .bind(attempt.pause.as_secs_f64())
        .bind(attempt.delivered)
        .execute(&mut *self.0)
        .await?;
        if settled.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "update webhook_deliveries set delivered = $2, status = $3, problem = $4,
                 next_at = now() + make_interval(secs => $5)
             where id = $1",
        )
        .bind(claim.delivery)
        .bind(attempt.delivered)
        .bind(attempt.status.map(i32::from))
        .bind(attempt.problem)
        .bind(attempt.again_in.map(|again| again.as_secs_f64()))
        .execute(&mut *self.0)
        .await?;
        if attempt.again_in.is_none() {
            let quiet = sqlx::query(
                "update webhooks set failures = 0, failing_since = null
                 where id = $1 and not exists (select 1 from webhook_deliveries
                                               where webhook = webhooks.id and next_at is not null)",
            );
            quiet.bind(claim.webhook).execute(&mut *self.0).await?;
        }
        Ok(true)
    }
}

#[async_trait]
impl Outbox for Postgres {
    async fn claim(&self, terms: &Terms) -> Result<Option<Claim>> {
        let mut tx = self.pool.begin().await?;
        let waiting: Option<Uuid> = sqlx::query_scalar(
            "select id from webhooks w where enabled and free_at <= now()
                 and exists (select 1 from webhook_deliveries
                             where webhook = w.id and next_at <= now())
                 and not exists (select 1 from organizations where key = w.organization and blocked)
                 and (select count(*) from webhooks
                      where organization = w.organization and lease is not null
                          and free_at > now()) < $1
             order by free_at limit 1 for update of w skip locked",
        )
        .bind(terms.places)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(webhook) = waiting else { return Ok(None) };
        sqlx::query(
            "update webhooks set lease = $2, free_at = now() + make_interval(secs => $3)
             where id = $1",
        )
        .bind(webhook)
        .bind(Uuid::new_v4())
        .bind(terms.lease.as_secs_f64())
        .execute(&mut *tx)
        .await?;
        let next: Option<i64> = sqlx::query_scalar(
            "select id from webhook_deliveries where webhook = $1 and next_at <= now()
             order by next_at, id limit 1",
        )
        .bind(webhook)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(delivery) = next else { return Ok(None) };
        let query = "update webhook_deliveries set attempts = attempts + 1, sent_at = now()
             where id = $1";
        sqlx::query(query).bind(delivery).execute(&mut *tx).await?;
        let claim = sqlx::query_as(
            "select w.lease, w.id as webhook, w.organization, w.name, w.url, w.secret, w.failures,
                 coalesce(w.failing_since < now() - make_interval(days => $2), false)
                     as failing_long,
                 d.id as delivery, d.message, d.event, d.data, d.created_at, d.attempts,
                 d.created_at < now() - make_interval(days => $2) as old
             from webhook_deliveries d join webhooks w on w.id = d.webhook where d.id = $1",
        );
        let claim = claim.bind(delivery).bind(terms.patience_days).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(claim)
    }
}
