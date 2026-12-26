use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{Result, Timestamp};

/// Who hears about the changes of an organization.
#[async_trait]
pub trait Subscribers: Send {
    /// Those that are turned on.
    async fn subscriptions(&mut self, organization: &str) -> Result<Vec<Subscription>>;
    /// Sends the message soon after the commit.
    async fn insert_delivery(&mut self, delivery: &NewDelivery<'_>) -> Result<()>;
}

/// A webhook is always locked before its deliveries.
#[async_trait]
pub trait Webhooks: Subscribers {
    async fn insert_webhook(&mut self, webhook: &NewWebhook<'_>) -> Result<()>;
    /// Locks it. `Error::NotFound` when it does not exist.
    async fn webhook(&mut self, organization: &str, id: Uuid) -> Result<WebhookRecord>;
    /// What was wrong with it is forgotten, and also what is being sent at the moment. Messages
    /// that wait after a failure are sent again at once.
    async fn update_webhook(&mut self, id: Uuid, webhook: &WebhookSettings<'_>) -> Result<()>;
    /// Also deletes its deliveries.
    async fn delete_webhook(&mut self, id: Uuid) -> Result<()>;
    async fn disable_webhook(&mut self, id: Uuid) -> Result<()>;
    /// Does not send what is waiting. A change that has not ended yet can still add more.
    async fn drop_deliveries(&mut self, webhook: Uuid) -> Result<()>;
    /// Before all others, and without a pause after failures. What is being sent now ends first.
    async fn send_first(&mut self, webhook: Uuid, message: Uuid) -> Result<()>;
    /// Locks the webhook. False when the claim is not valid any more, and nothing changes.
    /// Failures are forgotten after a success, and when no message is waiting any more.
    async fn settle(&mut self, claim: &Claim, attempt: &Attempt) -> Result<bool>;
}

/// What waits to be sent.
#[async_trait]
pub trait Outbox: Send + Sync {
    /// The next message that is due, of the webhook that has waited longest. For the time of
    /// `terms.lease`, nobody else gets a message for the same webhook. Does not wait for one that
    /// somebody is changing.
    async fn claim(&self, terms: &Terms) -> Result<Option<Claim>>;
}

#[derive(Debug, Clone, Copy)]
pub struct Terms {
    pub lease: Duration,
    /// For `Claim::old` and `Claim::failing_long`.
    pub patience_days: i32,
    /// Messages of one organization that are sent at the same time, so that slow receivers of
    /// one do not hold up the others.
    pub places: i64,
}

pub struct NewDelivery<'a> {
    pub webhook: Uuid,
    /// For the receiver, and the same in all attempts.
    pub message: Uuid,
    pub event: &'a str,
    pub data: &'a Value,
}

#[derive(Debug, Clone)]
pub struct Subscription {
    pub id: Uuid,
    /// Empty for all.
    pub events: Vec<String>,
    /// Empty for all.
    pub projects: Vec<String>,
}

pub struct WebhookSettings<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub events: &'a [String],
    pub projects: &'a [String],
    pub enabled: bool,
}

pub struct NewWebhook<'a> {
    pub id: Uuid,
    pub organization: &'a str,
    pub settings: WebhookSettings<'a>,
    pub secret: &'a str,
    /// For people to read.
    pub created_by: &'a str,
}

/// Not `Debug`, because the address can be a secret.
#[derive(Serialize)]
pub struct WebhookRecord {
    pub id: Uuid,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub projects: Vec<String>,
    pub enabled: bool,
    pub failing_since: Option<Timestamp>,
    pub created_by: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct DeliveryRecord {
    pub id: i64,
    pub message: Uuid,
    pub event: String,
    pub data: Value,
    pub created_at: Timestamp,
    /// When it is sent again.
    pub next_at: Option<Timestamp>,
    pub attempts: i32,
    pub sent_at: Option<Timestamp>,
    pub delivered: bool,
    pub status: Option<i32>,
    pub problem: Option<String>,
}

/// One message that nobody else sends now. Not `Debug`, because it has the secret.
pub struct Claim {
    pub lease: Uuid,
    pub webhook: Uuid,
    pub organization: String,
    pub name: String,
    pub url: String,
    pub secret: String,
    /// Attempts for this webhook that have failed since the last success.
    pub failures: i32,
    /// Whether they have failed for longer than the patience.
    pub failing_long: bool,
    pub delivery: i64,
    pub message: Uuid,
    pub event: String,
    pub data: Value,
    pub created_at: Timestamp,
    /// With this one.
    pub attempts: i32,
    /// Whether the message is older than the patience.
    pub old: bool,
}

/// How an attempt went.
#[derive(Debug, Clone, PartialEq)]
pub struct Attempt {
    pub delivered: bool,
    pub status: Option<u16>,
    pub problem: Option<&'static str>,
    /// `None` when the message is not sent again.
    pub again_in: Option<Duration>,
    /// Until the next message of the same webhook.
    pub pause: Duration,
}
