use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{MySql, Session};
use crate::db::{
    Attempt, Claim, NewDelivery, NewWebhook, Outbox, Result, Subscribers, Subscription, Terms,
    WebhookRecord, WebhookSettings, Webhooks,
};

#[async_trait]
impl Subscribers for Session {
    async fn subscriptions(&mut self, organization: &str) -> Result<Vec<Subscription>> {
        let rows = sqlx::query_as(
            "select id, events, projects from webhooks where organization = ? and enabled",
        );
        Ok(rows.bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn insert_delivery(&mut self, delivery: &NewDelivery<'_>) -> Result<()> {
        sqlx::query(
            "insert into webhook_deliveries (webhook, message, event, data) values (?, ?, ?, ?)",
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
             values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(webhook.id)
        .bind(webhook.organization)
        .bind(webhook.settings.name)
        .bind(webhook.settings.url)
        .bind(Json(webhook.settings.events))
        .bind(Json(webhook.settings.projects))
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
             from webhooks where organization = ? and id = ? for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn update_webhook(&mut self, id: Uuid, webhook: &WebhookSettings<'_>) -> Result<()> {
        sqlx::query(
            "update webhooks set name = ?, url = ?, events = ?, projects = ?, enabled = ?,
                 lease = null, free_at = now(6), failures = 0, failing_since = null
             where id = ?",
        )
        .bind(webhook.name)
        .bind(webhook.url)
        .bind(Json(webhook.events))
        .bind(Json(webhook.projects))
        .bind(webhook.enabled)
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        let query = sqlx::query(
            "update webhook_deliveries set next_at = now(6)
             where webhook = ? and next_at is not null",
        );
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn delete_webhook(&mut self, id: Uuid) -> Result<()> {
        for query in [
            "delete from webhooks where id = ?",
            "delete from webhook_deliveries where webhook = ?",
        ] {
            sqlx::query(query).bind(id).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn disable_webhook(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("update webhooks set enabled = false, lease = null where id = ?");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn drop_deliveries(&mut self, webhook: Uuid) -> Result<()> {
        let query = sqlx::query(
            "update webhook_deliveries set next_at = null
             where webhook = ? and next_at is not null",
        );
        query.bind(webhook).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn send_first(&mut self, webhook: Uuid, message: Uuid) -> Result<()> {
        // Longer than any message is kept.
        let query = "update webhooks set free_at = now(6) where id = ? and lease is null";
        sqlx::query(query).bind(webhook).execute(&mut *self.0).await?;
        let query = sqlx::query(
            "update webhook_deliveries set next_at = created_at - interval 30 day
             where webhook = ? and message = ?",
        );
        query.bind(webhook).bind(message).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn settle(&mut self, claim: &Claim, attempt: &Attempt) -> Result<bool> {
        let settled = sqlx::query(
            "update webhooks set lease = null, free_at = now(6) + interval ? second,
                 failures = if(?, 0, failures + 1),
                 failing_since = if(?, null, coalesce(failing_since, now(6)))
             where id = ? and lease = ?",
        )
        .bind(attempt.pause.as_secs() as i64)
        .bind(attempt.delivered)
        .bind(attempt.delivered)
        .bind(claim.webhook)
        .bind(claim.lease)
        .execute(&mut *self.0)
        .await?;
        if settled.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "update webhook_deliveries set delivered = ?, status = ?, problem = ?,
                 next_at = now(6) + interval ? second
             where id = ?",
        )
        .bind(attempt.delivered)
        .bind(attempt.status.map(i32::from))
        .bind(attempt.problem)
        .bind(attempt.again_in.map(|again| again.as_secs() as i64))
        .bind(claim.delivery)
        .execute(&mut *self.0)
        .await?;
        if attempt.again_in.is_none() {
            let quiet = sqlx::query(
                "update webhooks set failures = 0, failing_since = null
                 where id = ? and not exists (select 1 from webhook_deliveries
                                               where webhook = webhooks.id and next_at is not null)",
            );
            quiet.bind(claim.webhook).execute(&mut *self.0).await?;
        }
        Ok(true)
    }
}

#[async_trait]
impl Outbox for MySql {
    async fn claim(&self, terms: &Terms) -> Result<Option<Claim>> {
        let mut tx = self.pool.begin().await?;
        let waiting: Option<Uuid> = sqlx::query_scalar(
            "select id from webhooks w where enabled and free_at <= now(6)
                 and exists (select 1 from webhook_deliveries
                             where webhook = w.id and next_at <= now(6))
                 and not exists (select 1 from organizations
                                 where `key` = w.organization and blocked)
                 and (select count(*) from webhooks
                      where organization = w.organization and lease is not null
                          and free_at > now(6)) < ?
             order by free_at limit 1 for update of w skip locked",
        )
        .bind(terms.places)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(webhook) = waiting else { return Ok(None) };
        sqlx::query(
            "update webhooks set lease = ?, free_at = now(6) + interval ? second where id = ?",
        )
        .bind(Uuid::new_v4())
        .bind(terms.lease.as_secs() as i64)
        .bind(webhook)
        .execute(&mut *tx)
        .await?;
        let next: Option<i64> = sqlx::query_scalar(
            "select id from webhook_deliveries where webhook = ? and next_at <= now(6)
             order by next_at, id limit 1",
        )
        .bind(webhook)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(delivery) = next else { return Ok(None) };
        let query = "update webhook_deliveries set attempts = attempts + 1, sent_at = now(6)
             where id = ?";
        sqlx::query(query).bind(delivery).execute(&mut *tx).await?;
        let claim = sqlx::query_as(
            "select w.lease, w.id as webhook, w.organization, w.name, w.url, w.secret, w.failures,
                 coalesce(w.failing_since < now(6) - interval ? day, false) as failing_long,
                 d.id as delivery, d.message, d.event, d.data, d.created_at, d.attempts,
                 d.created_at < now(6) - interval ? day as old
             from webhook_deliveries d join webhooks w on w.id = d.webhook where d.id = ?",
        );
        let claim = claim.bind(terms.patience_days).bind(terms.patience_days).bind(delivery);
        let claim = claim.fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(claim)
    }
}
