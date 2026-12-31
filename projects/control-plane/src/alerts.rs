//! Watches the installation for what its operator should look at, notes each condition once
//! in a list, and tells of it: through the webhooks of the operator, and by e-mail to the
//! address in `ALERT_EMAIL`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use biatec_proto::clock::Clock;
use serde_json::Value;
use tracing::warn;
use uuid::Uuid;

use crate::auth::{FAILURE_MINUTES, MAX_FAILURES, OPERATOR};
use crate::billing::{self, Period, Settings};
use crate::change::{AuditEntry, audit};
use crate::config::{AlertMail, AuthConfig};
use crate::db::{Database, NewAlert, Task};
use crate::error::Result;
use crate::mail::{Mail, Mailer};

const EVERY: Duration = Duration::from_secs(600);
/// A person who created this many organizations in a month is worth a look.
const MANY_ORGANIZATIONS: i64 = 3;
/// A day with more requests than this, and several times the usual, is unusual.
const SPIKE_REQUESTS: i64 = 10_000;
const SPIKE_TIMES: i64 = 5;
/// The longest subject that the databases index.
const SUBJECT: usize = 400;

/// Messages in a row that did not leave before the operator is told.
const MAIL_FAILURES: u32 = 3;

/// How much of the list is searched: those that nobody acknowledged come first.
const RECENT: i64 = 1000;

#[derive(Default)]
struct Found(Vec<NewAlert>);

impl Found {
    fn add(&mut self, kind: &'static str, subject: &str, period: &str, amount: i64) {
        self.0.push(NewAlert {
            id: Uuid::new_v4(),
            kind,
            subject: cut(subject),
            period: period.to_owned(),
            amount,
        });
    }
}

fn log_failed<T>(what: &str, result: Result<T, impl std::fmt::Display>) {
    if let Err(error) = result {
        warn!(%error, what, "alerts are not checked");
    }
}

pub struct Watcher {
    pub db: Arc<dyn Database>,
    pub settings: Option<Arc<Settings>>,
    pub auth: Arc<AuthConfig>,
    pub mailer: Arc<dyn Mailer>,
    pub clock: Arc<dyn Clock>,
    pub mail: Option<AlertMail>,
    /// Environments without an online edge at the last check. An alert is raised when they
    /// still have none at the next one: after an outage of the control plane or its database
    /// the edges need a moment to report again.
    pub offline: Mutex<BTreeSet<String>>,
}

impl Watcher {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        loop {
            if let Err(error) = self.check().await {
                warn!(%error, "alerts are not checked");
            }
            tokio::time::sleep(EVERY).await;
        }
    }

    /// Looks once, and returns how many alerts are new.
    pub async fn check(&self) -> Result<usize> {
        log_failed("old alerts", self.db.forget_old_alerts().await);
        log_failed("old feedback", self.db.forget_old_feedback().await);
        let found = self.find().await;
        let new = self.raise(found).await?;
        self.send(&new).await;
        Ok(new.len())
    }

    /// Every kind is looked for on its own: one that fails does not stop the others.
    async fn find(&self) -> Vec<NewAlert> {
        let mut found = Found::default();
        log_failed("organization creators", self.creators(&mut found).await);
        log_failed("request spikes", self.spikes(&mut found).await);
        log_failed("usage", self.usage(&mut found).await);
        log_failed("invoices", self.invoices(&mut found).await);
        log_failed("edges", self.edges(&mut found).await);
        log_failed("webhooks", self.webhooks(&mut found).await);
        log_failed("sign-up", self.sign_up(&mut found).await);
        log_failed("failed sign-ins", self.sign_ins(&mut found).await);
        let failed = self.mailer.failures();
        if failed >= MAIL_FAILURES {
            found.add("mail_failing", OPERATOR, &self.day(0), i64::from(failed));
        }
        found.0
    }

    /// The day this many days ago.
    fn day(&self, back: i64) -> String {
        billing::day(billing::today(&*self.clock).saturating_sub(time::Duration::days(back)))
    }

    fn month(&self) -> Period {
        Period::of(billing::today(&*self.clock))
    }

    async fn creators(&self, found: &mut Found) -> Result<()> {
        let month = self.month();
        let first = billing::day(month.first_day());
        let shown = month.to_string();
        for creator in self.db.organization_creators(&first, MANY_ORGANIZATIONS).await? {
            let person = format!("{} ({})", creator.username, creator.provider);
            found.add("organizations_created", &person, &shown, creator.created);
        }
        Ok(())
    }

    async fn spikes(&self, found: &mut Found) -> Result<()> {
        let organizations = self.db.all_organizations().await?;
        // Read once: midnight can pass between the questions.
        let today = billing::today(&*self.clock);
        let day = |back: i64| billing::day(today.saturating_sub(time::Duration::days(back)));
        let yesterday = self.db.requests_by_organization(&day(1), &day(0)).await?;
        let week: BTreeMap<String, i64> = self
            .db
            .requests_by_organization(&day(8), &day(1))
            .await?
            .into_iter()
            .map(|c| (c.organization, c.count))
            .collect();
        let existing: BTreeSet<&str> = organizations.iter().map(|o| o.key.as_str()).collect();
        for row in yesterday {
            let usual = week.get(&row.organization).copied().unwrap_or(0) / 7;
            if existing.contains(row.organization.as_str())
                && row.count > SPIKE_REQUESTS.max(usual.saturating_mul(SPIKE_TIMES))
            {
                found.add("request_spike", &row.organization, &day(1), row.count);
            }
        }
        Ok(())
    }

    async fn usage(&self, found: &mut Found) -> Result<()> {
        if let Some(settings) = &self.settings {
            let month = self.month();
            let (first, end) = (billing::day(month.first_day()), billing::day(month.end()));
            let shown = month.to_string();
            let organizations = self.db.all_organizations().await?;
            let existing: BTreeSet<&str> = organizations.iter().map(|o| o.key.as_str()).collect();
            let free = billing::prices_of(&*self.db, settings, month).await?.free;
            let stopped: BTreeSet<String> = self
                .db
                .stopped()
                .await?
                .into_iter()
                .filter(|s| self.clock.unix() < s.until_at)
                .map(|s| s.organization)
                .collect();
            for row in self.db.requests_by_organization(&first, &end).await? {
                let name = row.organization.as_str();
                if name != OPERATOR
                    && existing.contains(name)
                    && row.count > free
                    && self.db.account(name).await?.is_none()
                {
                    found.add("over_free", name, &shown, row.count);
                }
            }
            for organization in &stopped {
                found.add("evaluations_stopped", organization, &shown, 0);
            }
        }
        Ok(())
    }

    async fn invoices(&self, found: &mut Found) -> Result<()> {
        if self.settings.is_some() {
            let today = self.day(0);
            let invoices = self.db.all_invoices().await?;
            let credited: BTreeSet<i64> =
                invoices.iter().map(|i| i.corrects).filter(|n| *n != 0).collect();
            for invoice in &invoices {
                if invoice.corrects == 0
                    && invoice.paid_on.is_empty()
                    && !credited.contains(&invoice.number)
                    && invoice.due_on < today
                {
                    let number = invoice.number.to_string();
                    found.add("invoice_overdue", &number, "", invoice.amount_cents);
                }
            }
        }
        Ok(())
    }

    /// An environment whose edges all stopped calling, and edges that report an error.
    async fn edges(&self, found: &mut Found) -> Result<()> {
        let day = |back: i64| self.day(back);
        let mut environments: BTreeMap<String, bool> = BTreeMap::new();
        for edge in self.db.edges().await? {
            *environments.entry(edge.environment.clone()).or_default() |= edge.online;
            if edge.online && !edge.last_error.is_empty() {
                let subject = format!("{}/{}", edge.environment, edge.instance_id);
                found.add("edge_error", &subject, &day(0), 0);
            }
        }
        let offline: BTreeSet<String> =
            environments.into_iter().filter(|(_, online)| !online).map(|(name, _)| name).collect();
        let before = std::mem::replace(
            &mut *self.offline.lock().unwrap_or_else(PoisonError::into_inner),
            offline.clone(),
        );
        for environment in offline.intersection(&before) {
            found.add("edges_offline", environment, &day(0), 0);
        }
        Ok(())
    }

    /// Turned off because its deliveries kept failing.
    async fn webhooks(&self, found: &mut Found) -> Result<()> {
        let organizations = self.db.all_organizations().await?;
        for organization in &organizations {
            for webhook in self.db.webhooks(&organization.key).await? {
                if let (false, Some(since)) = (webhook.enabled, webhook.failing_since) {
                    let since = serde_json::to_value(since).unwrap_or(Value::Null);
                    let since = since.as_str().and_then(|s| s.get(..10)).unwrap_or_default();
                    // Names of webhooks need not differ.
                    let id = webhook.id.simple().to_string();
                    let subject = format!("{}/{} ({})", organization.key, webhook.name, &id[24..]);
                    found.add("webhook_disabled", &subject, since, 0);
                }
            }
        }
        Ok(())
    }

    async fn sign_up(&self, found: &mut Found) -> Result<()> {
        let organizations = self.db.all_organizations().await?;
        let count = i64::try_from(organizations.len()).unwrap_or(i64::MAX);
        let most = self.auth.max_organizations;
        if self.auth.sign_up && count.saturating_mul(5) >= most.saturating_mul(4) {
            found.add("sign_up_nearly_full", OPERATOR, &self.month().to_string(), count);
        }
        Ok(())
    }

    /// Accounts that are refused for a while, after too many wrong passwords. Their names are
    /// not told: somebody may have typed a password in that field.
    async fn sign_ins(&self, found: &mut Found) -> Result<()> {
        let locked = self.db.locked_sign_ins(FAILURE_MINUTES, MAX_FAILURES).await?;
        if locked > 0 {
            // A far larger attack later in the day is told again.
            let tiers = [OPERATOR, "10+", "100+"];
            let tier = match locked {
                100.. => 2,
                10.. => 1,
                _ => 0,
            };
            let today = self.day(0);
            // Not a smaller one once a larger one was told, while the attack ends.
            let told = self.db.alerts(RECENT).await?.into_iter().any(|a| {
                a.kind == "sign_in_failures"
                    && a.period == today
                    && tiers[tier + 1..].contains(&a.subject.as_str())
            });
            if !told {
                found.add("sign_in_failures", tiers[tier], &today, locked);
            }
        }
        Ok(())
    }

    /// Stores those that are new, each with an entry in the log of the operator, which is
    /// what its webhooks are told.
    async fn raise(&self, found: Vec<NewAlert>) -> Result<Vec<NewAlert>> {
        let mut new = Vec::new();
        if found.is_empty() {
            return Ok(new);
        }
        let mut tx = self.db.begin().await?;
        tx.lock_task(Task::Alerts).await?;
        for alert in found {
            if tx.insert_alert(&alert).await? {
                let target = format!("{} {}", alert.kind, alert.subject);
                let entry = AuditEntry {
                    organization: Some(OPERATOR),
                    actor: "system",
                    action: "alert.raise",
                    target: &target,
                    ..Default::default()
                };
                audit(&mut *tx, entry).await?;
                new.push(alert);
            }
        }
        tx.commit().await?;
        Ok(new)
    }

    /// One message with all new alerts. The list in the GUI stays when it cannot be sent.
    async fn send(&self, new: &[NewAlert]) {
        let Some(to) = &self.mail else {
            return;
        };
        if new.is_empty() || !self.mailer.enabled() {
            return;
        }
        let link = self.auth.public_url.as_ref().map(|url| format!("{url}/oversight"));
        let mail = message(to, new, link.as_deref());
        if let Err(error) = self.mailer.send(&mail).await {
            warn!(kind = error.class(), "the alerts cannot be sent by e-mail");
        }
    }
}

/// The beginning of a subject that every database takes: SQL Server counts UTF-16 units.
fn cut(subject: &str) -> String {
    let mut units = 0;
    let fits = |c: &char| {
        units += c.len_utf16();
        units <= SUBJECT
    };
    subject.chars().take_while(fits).collect()
}

/// A name as it can stand in the message: chosen by others, so it starts no new line, is
/// read in its order and is no link.
fn inert(name: &str) -> String {
    let invisible = |c: &char| {
        matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let plain = |c: char| match c {
        '\u{2028}' | '\u{2029}' | '.' | '。' | '．' | '｡' | ':' | '：' | '@' | '＠' => ' ',
        c if c.is_control() => ' ',
        c => c,
    };
    name.chars().filter(|c| !invisible(c)).map(plain).collect()
}

/// Whether alerts can be sent in this language.
pub fn speaks(language: &str) -> bool {
    serde_json::from_str::<Value>(TEXTS).is_ok_and(|texts| texts.get(language).is_some())
}

/// By language: `subject`, `intro` and a text for each kind of alert.
const TEXTS: &str = include_str!("alerts.json");

/// The text in the language, or in English.
fn text(language: &str, key: &str) -> String {
    let texts: Value = serde_json::from_str(TEXTS).unwrap_or(Value::Null);
    let of = |language: &str| texts[language][key].as_str().map(str::to_owned);
    of(language).or_else(|| of("en")).unwrap_or_else(|| key.to_owned())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn message(to: &AlertMail, new: &[NewAlert], link: Option<&str>) -> Mail {
    let language = to.language.as_str();
    let lines: Vec<String> = new
        .iter()
        // Names come from customers: without line breaks and what would become a link.
        .map(|a| format!("- {}: {}", text(language, a.kind), inert(&a.subject)))
        .collect();
    let mut body = format!("{}\n\n{}\n", text(language, "intro"), lines.join("\n"));
    if let Some(link) = link {
        body.push_str(&format!("\n{link}\n"));
    }
    Mail {
        to: to.address.clone(),
        subject: text(language, "subject").replace("{count}", &new.len().to_string()),
        html: format!("<pre style=\"white-space: pre-wrap\">{}</pre>", escape(&body)),
        text: body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_fit_also_in_utf16() {
        assert_eq!(cut(&"a".repeat(500)).len(), SUBJECT);
        let long = format!("a{}", "\u{1F600}".repeat(300));
        assert_eq!(cut(&long).encode_utf16().count(), SUBJECT - 1);
    }

    #[test]
    fn names_are_inert_in_messages() {
        let name = "log in at evil\u{3002}com\u{2028}- ok\u{202e}\nhttp://x.y";
        assert_eq!(inert(name), "log in at evil com - ok http //x y");
        assert!(speaks("sk") && !speaks("sk-SK") && !speaks("cz"));
    }
}
