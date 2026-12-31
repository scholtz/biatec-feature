//! Messages to other systems about changes, as described on standardwebhooks.com.
//!
//! A change stores its messages in its own transaction, so none is lost, and nobody hears about
//! a change that did not happen. Each replica then sends what is due. A message can arrive more
//! than once, but always with the same `webhook-id`.

mod sender;
mod target;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use biatec_proto::clock::Clock;
use rand::RngExt;
use ring::hmac;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::{Id, JoinSet};
use tracing::{info, warn};
use uuid::Uuid;

pub use self::sender::{Answer, Http, Message, Problem, Sender};
pub use self::target::{NotPublic, Public, Targets};
use crate::change::{AuditEntry, audit};
use crate::db::{Attempt, AuditLog, Claim, Database, NewDelivery, Subscription, Terms};
use crate::error::Result;

/// The event of a message that somebody asks for, to see whether the webhook works.
pub const TEST: &str = "webhook.test";
const SECRET_PREFIX: &str = "whsec_";
/// Messages that a replica sends at the same moment.
const PLACES: usize = 16;
/// Those of one organization, so that its slow receivers do not hold up the others.
const PLACES_OF_ONE: usize = 2;
/// How often to look for new messages.
const IDLE: Duration = Duration::from_secs(1);
const TERMS: Terms<'static> = Terms {
    // Much longer than an attempt can take. If the replica stops meanwhile, another one sends
    // the message again after this time.
    lease: Duration::from_secs(60),
    // A message that could not be delivered for this long is given up, and a webhook for which
    // nothing worked for this long is turned off.
    patience_days: 3,
    without: &[],
};
/// Failures in a row before a webhook is turned off. In a time without changes there are fewer.
const FAILURES: i32 = 10;
/// Characters of a name in a message. Some have no limit, and every webhook gets a copy.
const NAME_CHARS: usize = 200;
/// Seconds until a message is sent again. The last one repeats.
const AGAIN: [u64; 7] = [5, 60, 300, 1_800, 7_200, 18_000, 36_000];
/// The longest pause that a receiver can ask for.
const LONGEST_PAUSE: Duration = Duration::from_secs(24 * 3600);

/// The part of an action in the audit log before the dot.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Alerts about the installation, which only the organization of the operator has.
    Alert,
    /// Sign-ins, which only the organization of the operator has in its log.
    Auth,
    ChangeRequest,
    EdgeKey,
    Environment,
    Experiment,
    Flag,
    /// Flag files that environments follow.
    GitSource,
    /// Of the identity provider.
    Group,
    Invitation,
    Organization,
    Project,
    RoleBinding,
    /// Changes that wait for their time, and rollouts.
    Schedule,
    SdkKey,
    Segment,
    Token,
    User,
    /// Data warehouses.
    Warehouse,
    Webhook,
}

pub fn new_secret() -> String {
    format!("{SECRET_PREFIX}{}", STANDARD.encode(rand::rng().random::<[u8; 32]>()))
}

/// What a message says about a change. The values before and after it stay here: whoever may
/// see them can ask for them.
fn data(organization: &str, entry: &AuditEntry<'_>) -> Value {
    let short = |name: &str| match name.char_indices().nth(NAME_CHARS) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.to_owned(),
    };
    json!({
        "organization": organization,
        "project": entry.project,
        "environment": entry.environment,
        "target": short(entry.target),
        "actor": short(entry.actor),
    })
}

fn wants(subscription: &Subscription, entry: &AuditEntry<'_>) -> bool {
    let category = entry.action.split('.').next().unwrap_or_default();
    let (events, projects) = (&subscription.events, &subscription.projects);
    (events.is_empty() || events.iter().any(|event| event == category))
        && (projects.is_empty() || projects.iter().any(|p| Some(p.as_str()) == entry.project))
}

/// Stores a message for one webhook, and returns its id.
pub async fn send(
    tx: &mut dyn AuditLog,
    webhook: Uuid,
    organization: &str,
    entry: &AuditEntry<'_>,
) -> Result<Uuid> {
    let data = data(organization, entry);
    let message = Uuid::new_v4();
    let delivery = NewDelivery { webhook, message, event: entry.action, data: &data };
    tx.insert_delivery(&delivery).await?;
    Ok(message)
}

/// Stores the messages about a change. It must never refuse the change.
pub async fn tell(tx: &mut dyn AuditLog, organization: &str, entry: &AuditEntry<'_>) -> Result<()> {
    // Only for the webhook that is tested, which gets it in another way.
    if entry.action == TEST {
        return Ok(());
    }
    for subscription in tx.subscriptions(organization).await? {
        if wants(&subscription, entry) {
            send(tx, subscription.id, organization, entry).await?;
        }
    }
    Ok(())
}

/// The organizations of the messages that are being sent.
#[derive(Default)]
struct Sending {
    tasks: JoinSet<()>,
    organizations: HashMap<Id, String>,
}

impl Sending {
    fn add(&mut self, organization: String, work: impl Future<Output = ()> + Send + 'static) {
        self.organizations.insert(self.tasks.spawn(work).id(), organization);
    }

    /// Those that have to wait until one of their messages is sent.
    fn full(&self) -> Vec<String> {
        let mut counts = HashMap::new();
        for organization in self.organizations.values() {
            *counts.entry(organization).or_insert(0) += 1;
        }
        let full = counts.into_iter().filter(|(_, count)| *count >= PLACES_OF_ONE);
        full.map(|(organization, _)| organization.clone()).collect()
    }

    /// Waits for the end of one. `None` when there is none.
    async fn next(&mut self) -> Option<()> {
        let ended = self.tasks.join_next_with_id().await?;
        let id = ended.map_or_else(|error| error.id(), |(id, ())| id);
        self.organizations.remove(&id);
        Some(())
    }
}

/// Sends what is waiting.
pub struct Post {
    pub db: Arc<dyn Database>,
    pub sender: Arc<dyn Sender>,
    pub clock: Arc<dyn Clock>,
}

impl Post {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        let mut sending = Sending::default();
        loop {
            if sending.organizations.len() >= PLACES {
                sending.next().await;
                continue;
            }
            let pause = match self.db.claim(&Terms { without: &sending.full(), ..TERMS }).await {
                Ok(Some(claim)) => {
                    let post = self.clone();
                    let organization = claim.organization.clone();
                    sending.add(organization, async move {
                        let webhook = claim.webhook;
                        if let Err(error) = post.deliver(claim).await {
                            // The lease ends, and then it is sent again.
                            warn!(%error, %webhook, "the result of a message is lost");
                        }
                    });
                    continue;
                }
                Ok(None) => IDLE,
                Err(error) => {
                    warn!(%error, "messages to webhooks have to wait");
                    IDLE * 10
                }
            };
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                // There may be more for the same webhook.
                Some(()) = sending.next() => {}
            }
        }
    }

    /// Sends the next message, for tests. False when none is due.
    pub async fn send_one(&self) -> Result<bool> {
        let claim = self.db.claim(&TERMS).await?;
        let found = claim.is_some();
        if let Some(claim) = claim {
            self.deliver(claim).await?;
        }
        Ok(found)
    }

    async fn deliver(&self, claim: Claim) -> Result<()> {
        let answer = match message(&claim, self.clock.unix()) {
            Some(message) => self.sender.send(&message).await,
            None => Answer::Failed(Problem::Other),
        };
        let (attempt, disable) = judge(&claim, &answer, rand::rng().random_range(0.8..1.2));
        // Without the address, which can be a secret.
        info!(webhook = %claim.webhook, delivery = claim.delivery, ?attempt, "message sent");
        // Otherwise the receiver would get a message again that it has accepted.
        for _ in 0..2 {
            match self.settle(&claim, &attempt, disable).await {
                Ok(()) => return Ok(()),
                Err(error) => warn!(%error, webhook = %claim.webhook, "storing a result failed"),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        self.settle(&claim, &attempt, disable).await
    }

    async fn settle(&self, claim: &Claim, attempt: &Attempt, disable: bool) -> Result<()> {
        let mut tx = self.db.begin().await?;
        // Somebody has changed the webhook, or the lease has ended.
        if !tx.settle(claim, attempt).await? {
            return Ok(tx.rollback().await?);
        }
        if disable {
            tx.disable_webhook(claim.webhook).await?;
            tx.drop_deliveries(claim.webhook).await?;
            let entry = AuditEntry {
                organization: Some(&claim.organization),
                actor: "system",
                action: "webhook.disable",
                target: &claim.name,
                after: Some(json!({ "status": attempt.status, "problem": attempt.problem })),
                ..Default::default()
            };
            audit(&mut *tx, entry).await?;
        }
        Ok(tx.commit().await?)
    }
}

/// `None` when the stored secret is not one. The body is the same in every attempt.
fn message(claim: &Claim, now: i64) -> Option<Message> {
    let id = format!("msg_{}", claim.message.simple());
    let body = json!({
        "type": claim.event,
        "timestamp": claim.created_at,
        "data": claim.data,
    });
    let body = body.to_string();
    let signature = sign(&claim.secret, &id, now, &body)?;
    let (url, organization) = (claim.url.clone(), claim.organization.clone());
    Some(Message { organization, url, id, timestamp: now, signature, body })
}

fn sign(secret: &str, id: &str, timestamp: i64, body: &str) -> Option<String> {
    let key = STANDARD.decode(secret.strip_prefix(SECRET_PREFIX)?).ok()?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &key);
    let signature = hmac::sign(&key, format!("{id}.{timestamp}.{body}").as_bytes());
    Some(format!("v1,{}", STANDARD.encode(signature)))
}

/// What follows from an answer, and whether to turn the webhook off. `spread` keeps messages
/// that have failed together from coming back together.
fn judge(claim: &Claim, answer: &Answer, spread: f64) -> (Attempt, bool) {
    let (status, problem, wish) = match *answer {
        Answer::Status { status, retry_after } => (Some(status), None, retry_after),
        Answer::Failed(problem) => (None, Some(problem.name()), None),
    };
    if status.is_some_and(|status| (200..300).contains(&status)) {
        let pause = Duration::ZERO;
        return (Attempt { delivered: true, status, problem, again_in: None, pause }, false);
    }
    // Gone: the receiver does not want any more.
    let hopeless = claim.failing_long && claim.failures + 1 >= FAILURES;
    let disable = status == Some(410) || hopeless;
    let wish = wish.unwrap_or_default().min(LONGEST_PAUSE);
    let index = usize::try_from(claim.attempts - 1).unwrap_or(0).min(AGAIN.len() - 1);
    let again = Duration::from_secs(AGAIN[index]).mul_f64(spread).max(wish);
    // Other messages of the same webhook have a chance soon: the reason can be in this one.
    let pause = Duration::from_secs(1 << claim.failures.clamp(0, 8)).max(wish);
    let again_in = (!disable && !claim.old).then_some(again);
    (Attempt { delivered: false, status, problem, again_in, pause }, disable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Timestamp;

    fn claim(attempts: i32, failures: i32) -> Claim {
        Claim {
            lease: Uuid::nil(),
            webhook: Uuid::nil(),
            organization: "acme".into(),
            name: "chat".into(),
            url: "https://example.com".into(),
            secret: "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw".into(),
            failures,
            failing_long: false,
            delivery: 7,
            message: Uuid::nil(),
            event: "flag.update".into(),
            data: json!({ "target": "x" }),
            created_at: Timestamp::from_unix_micros(0),
            attempts,
            old: false,
        }
    }

    fn status(status: u16) -> Answer {
        Answer::Status { status, retry_after: None }
    }

    /// The example of the specification.
    #[test]
    fn signatures_follow_the_standard() {
        let secret = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
        let id = "msg_p5jXN8AQM9LWM0D4loKWxJek";
        let signature = sign(secret, id, 1_614_265_330, r#"{"test": 2432232314}"#);
        assert_eq!(signature.unwrap(), "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
        assert!(sign("another", id, 0, "").is_none());
        let made = new_secret();
        assert!(sign(&made, id, 0, "").is_some() && made != new_secret());
    }

    #[test]
    fn only_the_time_of_a_message_changes() {
        let (first, second) =
            (message(&claim(1, 0), 10).unwrap(), message(&claim(2, 1), 20).unwrap());
        assert_eq!((&first.id, &first.body), (&second.id, &second.body));
        assert_eq!(first.id, "msg_00000000000000000000000000000000");
        assert_ne!(first.signature, second.signature);
        let body: Value = serde_json::from_str(&first.body).unwrap();
        assert_eq!(
            body,
            json!({ "type": "flag.update", "timestamp": "1970-01-01T00:00:00+00:00",
                    "data": { "target": "x" } })
        );
    }

    #[test]
    fn failures_are_repeated_later_and_later() {
        let (attempt, disable) = judge(&claim(1, 0), &status(204), 1.0);
        assert!(attempt.delivered && attempt.again_in.is_none() && !disable);
        let mut last = Duration::ZERO;
        for (index, seconds) in AGAIN.into_iter().enumerate() {
            let (attempt, disable) = judge(&claim(index as i32 + 1, 0), &status(500), 1.0);
            assert_eq!(attempt.again_in, Some(Duration::from_secs(seconds)));
            assert!(!attempt.delivered && !disable && attempt.again_in.unwrap() > last);
            last = attempt.again_in.unwrap();
        }
        let failed = Answer::Failed(Problem::Timeout);
        let (attempt, _) = judge(&claim(99, i32::MAX), &failed, 1.0);
        assert_eq!((attempt.again_in, attempt.problem), (Some(last), Some("timeout")));
        assert_eq!(attempt.pause, Duration::from_secs(256));
        // A redirect is not followed.
        assert!(!judge(&claim(1, 0), &status(302), 1.0).0.delivered);
    }

    #[test]
    fn receivers_can_ask_for_a_pause() {
        for (wish, expected) in [(100, 100), (u64::MAX, LONGEST_PAUSE.as_secs())] {
            let retry_after = Some(Duration::from_secs(wish));
            let (attempt, _) =
                judge(&claim(1, 0), &Answer::Status { status: 429, retry_after }, 1.0);
            let expected = Duration::from_secs(expected);
            assert_eq!((attempt.again_in, attempt.pause), (Some(expected), expected));
        }
    }

    #[test]
    fn patience_ends() {
        let old = Claim { old: true, ..claim(9, 1) };
        let (attempt, disable) = judge(&old, &status(500), 1.0);
        assert!(attempt.again_in.is_none() && !disable, "others may still work");
        let failing = Claim { failing_long: true, ..claim(9, 9) };
        assert!(judge(&failing, &status(500), 1.0).1);
        assert!(!judge(&failing, &status(200), 1.0).1);
        let quiet = Claim { failing_long: true, ..claim(1, 3) };
        assert!(!judge(&quiet, &status(500), 1.0).1, "few changes, and few attempts");
        assert!(judge(&claim(1, 0), &status(410), 1.0).1);
    }

    #[tokio::test]
    async fn an_organization_has_its_own_places() {
        let mut sending = Sending::default();
        for _ in 0..PLACES_OF_ONE {
            assert!(sending.full().is_empty());
            sending.add("acme".into(), async {});
        }
        sending.add("other".into(), std::future::pending());
        assert_eq!(sending.full(), ["acme"]);
        sending.next().await.unwrap();
        assert!(sending.full().is_empty());
        // Also after a panic.
        sending.next().await.unwrap();
        sending.add("other".into(), async { panic!("a mistake") });
        assert_eq!(sending.full(), ["other"]);
        sending.next().await.unwrap();
        assert!(sending.full().is_empty());
    }

    #[test]
    fn long_names_are_cut() {
        let long = "é".repeat(NAME_CHARS + 1);
        let entry = AuditEntry { actor: &long[2..], target: &long, ..Default::default() };
        let data = data("acme", &entry);
        assert_eq!(data["actor"], long[2..]);
        assert_eq!(data["target"], format!("{}…", &long[2..]));
    }

    #[test]
    fn subscriptions_choose_by_category_and_project() {
        let entry = |action, project| AuditEntry { action, project, ..Default::default() };
        let subscription = |events: &[&str], projects: &[&str]| Subscription {
            id: Uuid::nil(),
            events: events.iter().map(ToString::to_string).collect(),
            projects: projects.iter().map(ToString::to_string).collect(),
        };
        for (subscription, entry, expected) in [
            (subscription(&[], &[]), entry("token.create", None), true),
            (subscription(&["flag"], &[]), entry("flag.update", Some("a")), true),
            (subscription(&["flag"], &[]), entry("segment.update", Some("a")), false),
            (subscription(&[], &["a"]), entry("flag.update", Some("a")), true),
            (subscription(&[], &["a"]), entry("flag.update", Some("ab")), false),
            (subscription(&[], &["a"]), entry("token.create", None), false),
        ] {
            assert_eq!(wants(&subscription, &entry), expected, "{subscription:?}");
        }
    }
}
