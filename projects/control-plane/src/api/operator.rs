//! What the operator of an installation sees of the organizations in it: how much they are
//! used and billed, who may do what in each, and what was done lately. Read only.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::App;
use crate::auth::{OPERATOR, Permission, Principal};
use crate::billing::{self, CURRENCY, Period, Prices};
use crate::db::{Activity, AlertRecord, AuditFilter, AuditRecord, InvoiceRecord, Timestamp};
use crate::error::{Error, Result};
use crate::messages::Message;

/// Entries of one page of the logs.
const PAGE: i64 = 100;

#[derive(Deserialize)]
pub struct MonthQuery {
    /// `2027-01`. The present month when left out.
    period: Option<String>,
}

#[derive(Default, Serialize)]
struct Usage {
    /// Evaluation requests of the month.
    requests: i64,
    /// Those within the free allowance, and all of the operator's own.
    free: i64,
    /// Those that are charged.
    billable: i64,
    /// Those over the allowance that nobody is charged for: without billing details, or
    /// from before the terms were accepted.
    unbilled: i64,
}

impl Usage {
    fn add(&mut self, other: &Usage) {
        self.requests += other.requests;
        self.free += other.free;
        self.billable += other.billable;
        self.unbilled += other.unbilled;
    }
}

#[derive(Serialize)]
struct OrganizationUsage {
    /// Empty for a deleted organization that never entered billing details.
    key: String,
    name: String,
    deleted: bool,
    blocked: bool,
    created_at: Option<Timestamp>,
    created_by: Option<String>,
    projects: i64,
    members: usize,
    /// People who administer the whole organization.
    admins: usize,
    #[serde(flatten)]
    usage: Usage,
    /// Billing details are entered.
    account: bool,
    /// Evaluations are refused.
    stopped: bool,
    /// What the month costs until now.
    estimate_cents: i64,
}

/// The invoices of one month. Credit notes count in their month too.
#[derive(Default, Serialize)]
struct Money {
    invoices: i64,
    billed_cents: i64,
    paid_cents: i64,
    outstanding_cents: i64,
    overdue_cents: i64,
}

pub async fn overview(
    State(app): State<App>,
    principal: Principal,
    Query(query): Query<MonthQuery>,
) -> Result<Json<Value>> {
    principal.require_operator()?;
    let today = billing::today(&*app.clock);
    let period = match &query.period {
        Some(text) => Period::parse(text).ok_or_else(|| {
            Error::Invalid(Message::InvalidBillingField { field: "period".into() })
        })?,
        None => Period::of(today),
    };
    let (from, to) = (billing::day(period.first_day()), billing::day(period.end()));
    let counted: BTreeMap<String, i64> = app
        .db
        .requests_by_organization(&from, &to)
        .await?
        .into_iter()
        .map(|c| (c.organization, c.count))
        .collect();
    let prices = match app.billing.as_deref() {
        Some(settings) => Some(billing::prices_of(&*app.db, settings, period).await?),
        None => None,
    };
    let known = app.db.all_organizations().await?;
    let now = app.clock.unix();
    let stopped: BTreeSet<String> = app
        .db
        .stopped()
        .await?
        .into_iter()
        .filter(|s| now < s.until_at)
        .map(|s| s.organization)
        .collect();
    let mut known: HashMap<String, _> = known.into_iter().map(|o| (o.key.clone(), o)).collect();
    // Deleted organizations stay under other names, with what they used.
    let names: BTreeSet<String> = known.keys().chain(counted.keys()).cloned().collect();

    let mut total = Usage::default();
    let mut estimate = 0;
    let mut organizations = Vec::with_capacity(names.len());
    for name in names {
        let summary = known.remove(&name);
        let requests = counted.get(&name).copied().unwrap_or(0);
        let account = app.db.account(&name).await?;
        let (mut usage, mut estimate_cents) = (Usage { requests, ..Default::default() }, 0);
        match prices.as_ref().filter(|_| name != OPERATOR) {
            Some(prices) => {
                if let Some(account) = &account {
                    let since = billing::billed_from(account, period);
                    let after = match since < to {
                        true => app.db.requests_between(&name, &since, &to).await?,
                        false => 0,
                    };
                    estimate_cents = charged(prices, after);
                    // Nothing is charged for an amount under the minimum.
                    if estimate_cents > 0 {
                        usage.billable = (after - prices.free).max(0);
                    }
                }
                usage.free = requests.min(prices.free);
                usage.unbilled = (requests - usage.free - usage.billable).max(0);
            }
            None => usage.free = requests,
        }
        total.add(&usage);
        estimate += estimate_cents;
        let (members, admins) = match &summary {
            Some(_) => people(&app, &name).await?,
            None => (0, 0),
        };
        let deleted = summary.is_none();
        let former = account.as_ref().map(|a| a.former.clone()).filter(|f| !f.is_empty());
        organizations.push(OrganizationUsage {
            key: match deleted {
                true => former.unwrap_or_default(),
                false => name.clone(),
            },
            name: match (&summary, &account) {
                (Some(summary), _) => summary.name.clone(),
                (None, Some(account)) => account.company.clone(),
                (None, None) => String::new(),
            },
            deleted,
            blocked: summary.as_ref().is_some_and(|s| s.blocked),
            created_at: summary.as_ref().map(|s| s.created_at),
            created_by: summary.as_ref().and_then(|s| s.created_by.clone()),
            projects: summary.as_ref().map_or(0, |s| s.projects),
            members,
            admins,
            usage,
            account: account.is_some(),
            stopped: stopped.contains(&name),
            estimate_cents,
        });
    }
    // The busiest first.
    organizations.sort_by(|a, b| b.usage.requests.cmp(&a.usage.requests).then(a.key.cmp(&b.key)));
    let history = history(&app.db.all_invoices().await?, &billing::day(today));

    Ok(Json(json!({
        "period": period.to_string(),
        "billing": prices.is_some(),
        "currency": CURRENCY,
        "totals": total,
        "estimate_cents": estimate,
        "organizations": organizations,
        "invoiced": history,
    })))
}

/// As an invoice is issued: an amount under the minimum is not billed.
fn charged(prices: &Prices, requests: i64) -> i64 {
    let amount = prices.cents(requests);
    if amount < prices.minimum_cents { 0 } else { amount }
}

/// The invoices by month, the newest first.
fn history(invoices: &[InvoiceRecord], today: &str) -> Vec<Value> {
    let credited: BTreeSet<i64> =
        invoices.iter().map(|i| i.corrects).filter(|number| *number != 0).collect();
    let mut months: BTreeMap<&str, Money> = BTreeMap::new();
    for invoice in invoices {
        let month = months.entry(&invoice.period).or_default();
        month.billed_cents += invoice.amount_cents;
        if invoice.corrects != 0 {
            continue;
        }
        month.invoices += 1;
        // A credit note takes it out of what was billed, so also out of what was paid.
        if credited.contains(&invoice.number) {
            continue;
        }
        if !invoice.paid_on.is_empty() {
            month.paid_cents += invoice.amount_cents;
        } else {
            month.outstanding_cents += invoice.amount_cents;
            if invoice.due_on.as_str() < today {
                month.overdue_cents += invoice.amount_cents;
            }
        }
    }
    months
        .into_iter()
        .rev()
        .map(|(period, money)| {
            let mut value = json!(money);
            value["period"] = period.into();
            value
        })
        .collect()
}

/// How many members, and how many of them administer the whole organization and may sign in.
/// Members of directory groups are not known before they sign in, so they are not counted.
async fn people(app: &App, organization: &str) -> Result<(usize, usize)> {
    let members = app.db.members(organization).await?;
    let disabled: BTreeSet<_> = members.iter().filter(|m| m.disabled).map(|m| m.id).collect();
    let admins: BTreeSet<String> = app
        .db
        .role_bindings(organization)
        .await?
        .into_iter()
        .filter(|b| b.role.role == "admin")
        .filter(|b| b.role.project.is_none() && b.role.environment.is_none())
        .filter(|b| !b.role.user_id.is_some_and(|id| disabled.contains(&id)))
        .filter_map(|b| b.username)
        .collect();
    Ok((members.len(), admins.len()))
}

/// An organization that exists, else "not found".
async fn existing(app: &App, organization: &str) -> Result<()> {
    match app.db.all_organizations().await?.iter().any(|o| o.key == organization) {
        true => Ok(()),
        false => Err(Error::NotFound(Message::ItemNotFound)),
    }
}

/// Who may do what in an organization.
pub async fn access(
    State(app): State<App>,
    principal: Principal,
    Path(organization): Path<String>,
) -> Result<Json<Value>> {
    principal.require_operator()?;
    existing(&app, &organization).await?;
    Ok(Json(json!({
        "members": app.db.members(&organization).await?,
        "role_bindings": app.db.role_bindings(&organization).await?,
        "tokens": app.db.tokens(&organization).await?,
        "invitations": app.db.invitations(&organization).await?,
        "roles": app.db.custom_roles(&organization).await?,
    })))
}

#[derive(Deserialize)]
pub struct Older {
    /// Only entries that are older than the one with this id.
    before: Option<i64>,
}

/// The audit log of an organization.
pub async fn audit(
    State(app): State<App>,
    principal: Principal,
    Path(organization): Path<String>,
    Query(query): Query<Older>,
) -> Result<Json<Vec<AuditRecord>>> {
    principal.require_operator()?;
    existing(&app, &organization).await?;
    let filter = AuditFilter {
        organization: &organization,
        project: None,
        target: None,
        environment: None,
        within: None,
        access: true,
        before: query.before,
        limit: PAGE,
    };
    Ok(Json(app.db.audit(&filter).await?))
}

pub async fn alerts(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<AlertRecord>>> {
    principal.require_operator()?;
    Ok(Json(app.db.alerts(PAGE).await?))
}

pub async fn acknowledge(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    if !tx.acknowledge_alert(id, &principal.name).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Who did what lately, in every organization.
pub async fn activity(
    State(app): State<App>,
    principal: Principal,
    Query(query): Query<Older>,
) -> Result<Json<Vec<Activity>>> {
    principal.require_operator()?;
    Ok(Json(app.db.recent_activity(query.before, PAGE).await?))
}
