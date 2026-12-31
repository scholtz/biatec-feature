//! What organizations of the hosted service pay for their API requests: the prices, and the
//! invoices of finished months. Off unless the operator configures it, so a self-hosted
//! installation has none of it. The operator's own organization never pays.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use biatec_proto::clock::Clock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Date, Month, OffsetDateTime};
use tracing::{info, warn};
use uuid::Uuid;

use crate::auth::OPERATOR;
use crate::change;
use crate::db::{AccountRecord, Database, DayRequests, NewInvoice, Task};
use crate::error::Result;
use crate::limits;

pub const CURRENCY: &str = "EUR";

/// A month is billed from this day of the next one on. A request counts on the day its report
/// arrives, so nothing is added to the month any more.
const ISSUE_DAY: u8 = 3;
/// Finished months that are still billed when the service was not running.
const MONTHS_BACK: usize = 6;
const WAIT: Duration = Duration::from_secs(3600);

/// One part of the graduated price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier {
    /// The last request of a month that has this price. `None` for all further ones.
    pub up_to: Option<i64>,
    /// In cents of a euro.
    pub cents_per_million: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prices {
    /// Requests of a month that cost nothing.
    pub free: i64,
    pub tiers: Vec<Tier>,
    /// A smaller amount is not invoiced.
    pub minimum_cents: i64,
}

impl Default for Prices {
    fn default() -> Self {
        let tier = |up_to, cents_per_million| Tier { up_to, cents_per_million };
        Self {
            free: 10_000,
            tiers: vec![tier(Some(10_000_000), 500), tier(Some(50_000_000), 300), tier(None, 100)],
            minimum_cents: 100,
        }
    }
}

/// The requests that one tier applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub from: i64,
    pub to: i64,
    pub requests: i64,
    pub cents_per_million: i64,
    pub amount_cents: i64,
}

impl Prices {
    /// Reads tiers such as `10000000:500,50000000:300,:100`: the last request of each tier
    /// and its price for a million, the last one without an end.
    pub fn parse_tiers(text: &str) -> Option<Vec<Tier>> {
        let mut tiers: Vec<Tier> = Vec::new();
        for part in text.split(',') {
            let (up_to, price) = part.trim().split_once(':')?;
            let up_to = match up_to.trim() {
                "" => None,
                number => Some(number.parse().ok().filter(|n| *n > 0)?),
            };
            let cents_per_million = price.trim().parse().ok().filter(|price| *price >= 0)?;
            // Each one ends after the one before, and only the last one never.
            let after = tiers.last().is_none_or(|last| {
                last.up_to.is_some_and(|before| up_to.is_none_or(|end| end > before))
            });
            if !after {
                return None;
            }
            tiers.push(Tier { up_to, cents_per_million });
        }
        tiers.last()?.up_to.is_none().then_some(tiers)
    }

    /// What `requests` of one month cost, by tier. Each line is rounded down to a cent.
    pub fn lines(&self, requests: i64) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut done = self.free;
        for tier in &self.tiers {
            let to = tier.up_to.map_or(requests, |end| end.min(requests));
            if to <= done {
                continue;
            }
            let count = to - done;
            let amount = i128::from(count) * i128::from(tier.cents_per_million) / 1_000_000;
            lines.push(Line {
                from: done + 1,
                to,
                requests: count,
                cents_per_million: tier.cents_per_million,
                amount_cents: i64::try_from(amount).unwrap_or(i64::MAX),
            });
            done = to;
        }
        lines
    }

    pub fn cents(&self, requests: i64) -> i64 {
        self.lines(requests).iter().fold(0, |sum, line| sum.saturating_add(line.amount_cents))
    }
}

/// How the seller stands to value added tax. Neither of them charges it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vat {
    /// Not registered.
    None,
    /// Registered under §7a of the Slovak law, for services across borders.
    Registered7a,
}

#[derive(Debug, Clone, Serialize)]
pub struct Seller {
    pub name: String,
    pub address: String,
    /// IČO.
    pub registration_id: String,
    /// DIČ.
    pub tax_id: String,
    /// IČ DPH, only when registered.
    pub vat_id: String,
    /// The register that the company is in.
    pub register: String,
    pub iban: String,
    pub swift: String,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub seller: Seller,
    pub vat: Vat,
    /// Two letters, such as `SK`: where customers can be.
    pub countries: Vec<String>,
    pub due_days: u16,
    pub prices: Prices,
    /// Added to every invoice.
    pub note: String,
}

impl Settings {
    fn notes(&self, buyer: &AccountRecord) -> Vec<String> {
        let mut notes = vec![match self.vat {
            Vat::None => "Dodávateľ nie je platiteľom DPH. / The supplier is not registered for VAT.",
            Vat::Registered7a => {
                "Dodávateľ nie je platiteľom DPH, registrovaný je podľa § 7a zákona č. 222/2004 \
                 Z. z. / The supplier is registered for VAT under section 7a only."
            }
        }
        .to_owned()];
        if self.vat == Vat::Registered7a && buyer.country != "SK" && !buyer.vat_id.is_empty() {
            notes.push("Prenesenie daňovej povinnosti. / Reverse charge.".into());
        }
        if !self.note.is_empty() {
            notes.push(self.note.clone());
        }
        notes
    }
}

/// A calendar month in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    year: i32,
    month: Month,
}

impl Period {
    pub fn of(date: Date) -> Self {
        Self { year: date.year(), month: date.month() }
    }

    /// From `2027-01`.
    pub fn parse(text: &str) -> Option<Self> {
        let (year, month) = text.split_once('-')?;
        let month = Month::try_from(month.parse::<u8>().ok()?).ok()?;
        let period = Self { year: year.parse().ok()?, month };
        (period.to_string() == text && (2000..9999).contains(&period.year)).then_some(period)
    }

    pub fn previous(self) -> Self {
        let year = if self.month == Month::January { self.year - 1 } else { self.year };
        Self { year, month: self.month.previous() }
    }

    pub fn first_day(self) -> Date {
        Date::from_calendar_date(self.year, self.month, 1).unwrap_or(Date::MIN)
    }

    /// The first day of the next month.
    pub fn end(self) -> Date {
        let year = if self.month == Month::December { self.year + 1 } else { self.year };
        Date::from_calendar_date(year, self.month.next(), 1).unwrap_or(Date::MAX)
    }
}

impl std::fmt::Display for Period {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}", self.year, u8::from(self.month))
    }
}

/// `2027-01-31`.
pub fn day(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), u8::from(date.month()), date.day())
}

pub fn today(clock: &dyn Clock) -> Date {
    OffsetDateTime::from_unix_timestamp(clock.unix()).map_or(Date::MIN, OffsetDateTime::date)
}

/// What of a month is billed: the days since the organization accepted the terms.
pub fn billed_from(account: &AccountRecord, period: Period) -> String {
    day(period.first_day()).max(account.accepted_on.clone())
}

/// Days after the free requests are used up until evaluations are refused.
const GRACE_DAYS: i64 = 3;
const ENFORCE: Duration = Duration::from_secs(600);

/// The day on which each of these organizations passed the free requests.
pub fn passed(usage: &[DayRequests], free: i64) -> Vec<(&str, &str)> {
    let mut passed: Vec<(&str, &str)> = Vec::new();
    let (mut organization, mut sum) = ("", 0_i64);
    for row in usage {
        if row.organization != organization {
            (organization, sum) = (&row.organization, 0);
        }
        let before = sum;
        sum = sum.saturating_add(row.count);
        if before <= free && sum > free {
            passed.push((organization, &row.day));
        }
    }
    passed
}

/// Refuses the evaluations of organizations that are over the free requests without billing
/// details, after the grace, and lets them through again.
pub struct Enforcer {
    pub db: Arc<dyn Database>,
    /// Without billing nobody is stopped, also who was before it was switched off.
    pub settings: Option<Arc<Settings>>,
    pub clock: Arc<dyn Clock>,
}

impl Enforcer {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        loop {
            if let Err(error) = self.enforce().await {
                warn!(%error, "free requests are not checked");
            }
            tokio::time::sleep(ENFORCE).await;
        }
    }

    pub async fn enforce(&self) -> Result<()> {
        let mut over = BTreeMap::new();
        if let Some(settings) = &self.settings {
            let today = today(&*self.clock);
            let period = Period::of(today);
            let from = day(period.first_day());
            let usage = self.db.unaccounted_requests(&from).await?;
            let latest = day(today.saturating_sub(time::Duration::days(GRACE_DAYS)));
            let until = period.end().midnight().assume_utc().unix_timestamp();
            let free = prices_of(&*self.db, settings, period).await?.free;
            for (organization, on) in passed(&usage, free) {
                if organization != OPERATOR && *on < *latest {
                    over.insert(organization.to_owned(), until);
                }
            }
        }
        let stops = self.db.stopped().await?;
        let stopped: BTreeMap<String, i64> =
            stops.into_iter().map(|stop| (stop.organization, stop.until_at)).collect();
        // What has to change. One that fails does not keep the others waiting.
        let stop = over.iter().filter(|(name, until)| stopped.get(*name) != Some(*until));
        let lift = stopped.keys().filter(|name| !over.contains_key(*name));
        let changes =
            lift.map(|name| (name, None)).chain(stop.map(|(name, until)| (name, Some(*until))));
        let mut result = Ok(());
        for (organization, until) in changes {
            match set_stopped(&*self.db, organization, until).await {
                Ok(false) => {}
                Ok(true) if until.is_some() => {
                    info!(organization, "evaluations are refused: the free requests are used up");
                }
                Ok(true) => info!(organization, "evaluations are answered again"),
                Err(error) => {
                    warn!(%error, organization, "its evaluations stay as they are");
                    result = Err(error);
                }
            }
        }
        result
    }
}

/// Notes it and publishes the projects of the organization anew, so that the edges hear it.
/// Without `until` the evaluations are answered again. An organization with billing details
/// is never stopped. Says whether anything changed.
pub async fn set_stopped(
    db: &dyn Database,
    organization: &str,
    until: Option<i64>,
) -> Result<bool> {
    // Projects are locked before their organization, see `limits::lock`, so one can be added
    // between the two. Then this begins again.
    for _ in 0..3 {
        let mut tx = db.begin().await?;
        let projects = tx.lock_projects_of(organization).await?;
        tx.lock_organization(organization).await?;
        // No project is added from here on.
        let listed = db.projects(organization).await?;
        if listed.iter().any(|project| !projects.contains(&project.project.key)) {
            tx.rollback().await?;
            continue;
        }
        // The details may have been entered just now.
        if until.is_some() && tx.billing_account(organization).await?.is_some() {
            tx.rollback().await?;
            return Ok(false);
        }
        tx.set_stopped(organization, until).await?;
        for project in &projects {
            change::republish(&mut *tx, project).await?;
        }
        tx.announce().await?;
        tx.commit().await?;
        return Ok(true);
    }
    Err(crate::error::Error::Internal(format!(
        "projects of {organization} are being added all the time"
    )))
}

/// The prices of a month: those in force when it began, so that a change applies from the next
/// one. A month without any kept, when billing was not running, has the present ones.
pub async fn prices_of(db: &dyn Database, settings: &Settings, period: Period) -> Result<Prices> {
    let Some(document) = db.month_prices(&period.to_string()).await? else {
        return Ok(settings.prices.clone());
    };
    serde_json::from_str(&document).map_err(|error| {
        crate::error::Error::Internal(format!("the prices of {period} are unreadable: {error}"))
    })
}

/// Issues the invoices of finished months.
pub struct Issuer {
    pub db: Arc<dyn Database>,
    pub settings: Arc<Settings>,
    pub clock: Arc<dyn Clock>,
}

impl Issuer {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        let mut planned = false;
        loop {
            // Once for each start, so that a replica that still has the settings from before
            // does not take back a plan in a later round.
            if !planned {
                match self.plan().await {
                    Ok(()) => planned = true,
                    Err(error) => warn!(%error, "the prices of the next month are not noted"),
                }
            }
            if let Err(error) = self.issue_due().await {
                warn!(%error, "invoices have to wait");
            }
            tokio::time::sleep(WAIT).await;
        }
    }

    /// The next month has the present prices, also when it had others planned.
    async fn plan(&self) -> Result<()> {
        let next = Period::of(Period::of(today(&*self.clock)).end());
        let prices = json!(self.settings.prices).to_string();
        self.db.plan_month_prices(&next.to_string(), &prices).await?;
        Ok(())
    }

    /// Issues what is missing, the oldest month first.
    pub async fn issue_due(&self) -> Result<()> {
        let today = today(&*self.clock);
        let prices = json!(self.settings.prices).to_string();
        let current = Period::of(today);
        self.db.keep_month_prices(&current.to_string(), &prices).await?;
        // Also the next one, so that it is priced right when its first round comes after a
        // change.
        let next = Period::of(current.end());
        self.db.keep_month_prices(&next.to_string(), &prices).await?;
        let mut periods = Vec::new();
        let mut period = Period::of(today);
        for back in 0..MONTHS_BACK {
            period = period.previous();
            if back > 0 || today.day() >= ISSUE_DAY {
                periods.push(period);
            }
        }
        // One account must not keep the others waiting. Its later months wait for the one
        // that failed, as settling one settles those before it.
        let mut failed = HashSet::new();
        let mut result = Ok(());
        for period in periods.into_iter().rev() {
            for account in self.db.unbilled_accounts(&period.to_string()).await? {
                if failed.contains(&account.id) {
                    continue;
                }
                match self.issue(&account, period, today).await {
                    Ok(true) => {}
                    // Its later months would settle this one too.
                    Ok(false) => _ = failed.insert(account.id),
                    Err(error) => {
                        warn!(%error, organization = account.organization, %period, "no invoice");
                        failed.insert(account.id);
                        result = Err(error);
                    }
                }
            }
        }
        result
    }

    /// False when the month has to wait for the next time.
    async fn issue(&self, listed: &AccountRecord, period: Period, today: Date) -> Result<bool> {
        // The operator's own requests cost nothing, also with billing details.
        if listed.organization == OPERATOR {
            return Ok(true);
        }
        let mut tx = self.db.begin().await?;
        // Changing the details and deleting the organization take the same lock, so the
        // account and its requests stay as they are read now.
        limits::lock(&mut *tx, &listed.organization, None).await?;
        // One after the other, so that numbers have no gaps.
        tx.lock_task(Task::Invoicing).await?;
        let account = tx.billing_account(&listed.organization).await?;
        // Just deleted: the next time finds it under its new name.
        let Some(account) = account.filter(|account| account.id == listed.id) else {
            tx.rollback().await?;
            return Ok(false);
        };
        let from = billed_from(&account, period);
        let to = day(period.end());
        let requests = match from < to {
            true => self.db.requests_between(&account.organization, &from, &to).await?,
            false => 0,
        };
        let prices = prices_of(&*self.db, &self.settings, period).await?;
        let amount = prices.cents(requests);
        // Another replica may have been first.
        if !tx.settle_month(account.id, &period.to_string()).await? {
            tx.rollback().await?;
            return Ok(true);
        }
        if amount <= 0 || amount < prices.minimum_cents {
            // Of a deleted organization nothing is left to bill: its details are not needed.
            if !account.former.is_empty()
                && self.db.requests_between(&account.organization, &to, "9999-01-01").await? == 0
            {
                tx.forget_account(account.id).await?;
            }
            tx.commit().await?;
            return Ok(true);
        }
        let key = match account.former.is_empty() {
            true => &account.organization,
            false => &account.former,
        };
        let number = next_number(&mut *tx, today.year()).await?;
        let document = json!({
            "seller": self.settings.seller,
            "buyer": buyer(&account),
            "period_start": day(period.first_day()),
            "period_end": day(period.end().previous_day().unwrap_or(Date::MAX)),
            "billed_from": from,
            "free_requests": prices.free,
            "lines": prices.lines(requests),
            "notes": self.settings.notes(&account),
        });
        let due = today.saturating_add(time::Duration::days(self.settings.due_days.into()));
        tx.insert_invoice(&NewInvoice {
            id: Uuid::new_v4(),
            number,
            account: account.id,
            organization: key,
            period: &period.to_string(),
            issued_on: &day(today),
            due_on: &day(due),
            requests,
            amount_cents: amount,
            corrects: 0,
            document: &document,
        })
        .await?;
        tx.commit().await?;
        info!(number, organization = key, "invoice issued");
        Ok(true)
    }
}

/// The year and a running number, which is also the variable symbol of the payment.
pub async fn next_number(tx: &mut dyn crate::db::Transaction, year: i32) -> Result<i64> {
    let start = i64::from(year) * 100_000;
    let last = tx.last_invoice_number(start, start + 100_000).await?;
    Ok(last.unwrap_or(start) + 1)
}

fn buyer(account: &AccountRecord) -> Value {
    json!({
        "company": account.company, "street": account.street, "city": account.city,
        "postal_code": account.postal_code, "country": account.country,
        "registration_id": account.registration_id, "tax_id": account.tax_id,
        "vat_id": account.vat_id,
        // Where the invoice goes, also when the organization is gone.
        "email": account.email,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_price_is_graduated_and_rounded_down() {
        let prices = Prices::default();
        for (requests, cents) in [
            (0, 0),
            (10_000, 0),
            (11_999, 0),
            (12_000, 1),
            (1_000_000, 495),
            (10_000_000, 4_995),
            (50_000_000, 16_995),
            (250_000_000, 36_995),
            (1_000_000_000, 111_995),
        ] {
            assert_eq!(prices.cents(requests), cents, "{requests}");
        }
        let lines = prices.lines(60_000_000);
        let parts: Vec<_> = lines.iter().map(|l| (l.from, l.to, l.amount_cents)).collect();
        assert_eq!(
            parts,
            [
                (10_001, 10_000_000, 4_995),
                (10_000_001, 50_000_000, 12_000),
                (50_000_001, 60_000_000, 1_000),
            ]
        );
        assert!(prices.cents(i64::MAX) > 0);
    }

    #[test]
    fn tiers_are_read_in_order_and_end_without_a_limit() {
        let parsed = Prices::parse_tiers("10000000:500, 50000000:300,:100").unwrap();
        assert_eq!(parsed, Prices::default().tiers);
        for wrong in ["", ":1,:2", "10:1", "10:1,5:2,:3", "x:1,:1", "10:-1,:1", "0:1,:1", "10"] {
            assert_eq!(Prices::parse_tiers(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_free_requests_are_passed_on_one_day() {
        let row = |organization: &str, day: &str, count| DayRequests {
            organization: organization.into(),
            day: day.into(),
            count,
        };
        let usage = [
            row("a", "2027-01-01", 6),
            row("a", "2027-01-02", 4),
            row("a", "2027-01-03", 1),
            row("a", "2027-01-04", 9),
            row("b", "2027-01-02", 10),
            row("c", "2027-01-05", 11),
        ];
        assert_eq!(passed(&usage, 10), [("a", "2027-01-03"), ("c", "2027-01-05")]);
    }

    #[test]
    fn months_follow_the_calendar() {
        let date = |y, m, d| Date::from_calendar_date(y, m, d).unwrap();
        let january = Period::of(date(2027, Month::January, 15));
        assert_eq!(january.to_string(), "2027-01");
        let december = january.previous();
        assert_eq!(december.to_string(), "2026-12");
        assert_eq!(day(december.first_day()), "2026-12-01");
        assert_eq!(day(december.end()), "2027-01-01");
    }
}
