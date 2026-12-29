//! Billing details, prices and invoices: for the administrators of an organization, and for
//! the operator, who marks invoices as paid and corrects them.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::warn;
use uuid::Uuid;

use super::Body;
use crate::App;
use crate::auth::{OPERATOR, Permission, Principal};
use crate::billing::{self, CURRENCY, Period, Settings};
use crate::change::{AuditEntry, audit};
use crate::db::{AccountRecord, NewInvoice, Task};
use crate::error::{Error, Result};
use crate::limits;
use crate::messages::Message;

/// Billing of the organization that the caller works in. The operator's one never pays.
fn offered<'a>(app: &'a App, principal: &Principal) -> Option<&'a Settings> {
    app.billing.as_deref().filter(|_| principal.organization != OPERATOR)
}

pub async fn overview(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let Some(settings) = offered(&app, &principal) else {
        return Ok(Json(json!({ "offered": false })));
    };
    let organization = &principal.organization;
    let account = app.db.account(organization).await?;
    let period = Period::of(billing::today(&*app.clock));
    let from = match &account {
        Some(account) => billing::billed_from(account, period),
        None => billing::day(period.first_day()),
    };
    let to = billing::day(period.end());
    let requests = app.db.requests_between(organization, &from, &to).await?;
    let mut invoices = app.db.invoices(organization).await?;
    // Who of the operator noted a payment is not for customers.
    for invoice in &mut invoices {
        invoice.paid_by.clear();
    }
    let prices = billing::prices_of(&*app.db, settings, period).await?;
    let free = prices.free;
    let stops = app.db.stopped().await?;
    let now = app.clock.unix();
    let stopped = stops.iter().any(|s| s.organization == *organization && now < s.until_at);
    Ok(Json(json!({
        "offered": true,
        // Evaluations are refused: the free requests are used up and there are no details.
        "stopped": stopped,
        // Without billing details: the part of the free requests that is used.
        "free_used_percent": (free > 0 && account.is_none())
            .then(|| requests.saturating_mul(100) / free),
        "currency": CURRENCY,
        "prices": prices,
        "countries": settings.countries,
        "account": account,
        // What the month would cost until now.
        "month": {
            "period": period.to_string(),
            "from": from,
            "requests": requests,
            "amount_cents": prices.cents(requests),
        },
        "invoices": invoices,
    })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAccount {
    company: String,
    street: String,
    city: String,
    postal_code: String,
    /// Two letters, such as `SK`.
    country: String,
    /// The number of the company in its register (IČO).
    registration_id: String,
    #[serde(default)]
    tax_id: String,
    #[serde(default)]
    vat_id: String,
    /// Where questions about invoices go.
    email: String,
    /// Required the first time: the company accepts the terms and the prices.
    #[serde(default)]
    accept_terms: bool,
}

/// Trimmed, without control characters, and not longer than `most` characters.
fn field(name: &str, value: &str, least: usize, most: usize) -> Result<String> {
    let value = value.trim();
    let length = value.chars().count();
    if length < least || length > most || value.chars().any(char::is_control) {
        return Err(Error::Invalid(Message::InvalidBillingField { field: name.into() }));
    }
    Ok(value.to_owned())
}

/// Enters or changes the billing details. A person has to do it, as they accept the terms
/// for the company.
pub async fn save(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewAccount>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    if !principal.id.starts_with("user:") {
        return Err(Error::Forbidden(Message::PersonRequired));
    }
    let Some(settings) = offered(&app, &principal) else {
        return Err(Error::NotFound(Message::BillingNotOffered));
    };
    let country = body.country.trim().to_ascii_uppercase();
    if !settings.countries.contains(&country) {
        let countries = settings.countries.join(", ");
        return Err(Error::Invalid(Message::BillingCountry { countries: countries.into() }));
    }
    let email = field("email", &body.email, 3, 254)?;
    if crate::mail::valid_address(&email).is_err() {
        return Err(Error::Invalid(Message::InvalidBillingField { field: "email".into() }));
    }
    let organization = principal.organization.clone();
    let mut tx = app.db.begin().await?;
    // Deleting the organization takes the same lock, so none of its details come back.
    limits::lock(&mut *tx, &organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let (id, accepted_on, accepted_by) = match tx.billing_account(&organization).await? {
        Some(known) => (known.id, known.accepted_on, known.accepted_by),
        None if body.accept_terms => {
            let today = billing::day(billing::today(&*app.clock));
            (Uuid::new_v4(), today, principal.name.clone())
        }
        None => return Err(Error::Invalid(Message::TermsRequired)),
    };
    let account = AccountRecord {
        id,
        organization,
        former: String::new(),
        company: field("company", &body.company, 1, 200)?,
        street: field("street", &body.street, 1, 200)?,
        city: field("city", &body.city, 1, 100)?,
        postal_code: field("postal_code", &body.postal_code, 1, 20)?,
        country,
        registration_id: field("registration_id", &body.registration_id, 1, 30)?,
        tax_id: field("tax_id", &body.tax_id, 0, 30)?,
        vat_id: field("vat_id", &body.vat_id, 0, 30)?,
        email,
        accepted_on,
        accepted_by,
    };
    tx.save_account(&account).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "organization.billing",
        target: &account.company,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    // With billing details nothing is refused any more. What fails here, the next round does.
    // The details are saved, whatever happens here.
    if let Err(error) = lift(&app, &principal.organization).await {
        warn!(%error, "the next round lets the evaluations through");
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn lift(app: &App, organization: &str) -> Result<()> {
    if app.db.stopped().await?.iter().any(|stop| stop.organization == organization) {
        billing::set_stopped(&*app.db, organization, None).await?;
    }
    Ok(())
}

/// The invoices of all organizations, for the operator.
pub async fn all(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require_operator()?;
    Ok(Json(json!(app.db.all_invoices().await?)))
}

/// The payment of an invoice has arrived. For the operator.
pub async fn paid(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    // Not while it is corrected.
    tx.lock_task(Task::Invoicing).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let invoice = tx.invoice(id).await?.ok_or(Error::NotFound(Message::ItemNotFound))?;
    // Nothing is due for a credit note or a corrected invoice.
    if invoice.corrects != 0 || tx.has_credit(invoice.number).await? {
        return Err(Error::Conflict(Message::InvoiceClosed));
    }
    let today = billing::day(billing::today(&*app.clock));
    if !tx.mark_paid(id, &today, &principal.name).await? {
        return Err(Error::Conflict(Message::InvoiceClosed));
    }
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor: &principal.name,
        action: "organization.invoice_paid",
        target: &invoice.number.to_string(),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    /// Printed on the credit note.
    reason: String,
}

/// Issues a credit note for the whole of an invoice. The invoice itself does not change. For
/// the operator.
pub async fn credit(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
    Body(body): Body<Correction>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let reason = field("reason", &body.reason, 1, 500)?;
    let mut tx = app.db.begin().await?;
    // Before anything is read, as for invoices.
    tx.lock_task(Task::Invoicing).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let invoice = tx.invoice(id).await?.ok_or(Error::NotFound(Message::ItemNotFound))?;
    // A credit note is not corrected, and an invoice only once.
    if invoice.corrects != 0 || tx.has_credit(invoice.number).await? {
        return Err(Error::Conflict(Message::InvoiceClosed));
    }
    let today = billing::today(&*app.clock);
    let number = billing::next_number(&mut *tx, today.year()).await?;
    let mut document = invoice.document.clone();
    document["reason"] = reason.into();
    let day = billing::day(today);
    tx.insert_invoice(&NewInvoice {
        id: Uuid::new_v4(),
        number,
        account: invoice.account,
        organization: &invoice.organization,
        period: &invoice.period,
        issued_on: &day,
        due_on: &day,
        requests: invoice.requests,
        amount_cents: -invoice.amount_cents,
        corrects: invoice.number,
        document: &document,
    })
    .await?;
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor: &principal.name,
        action: "organization.invoice_credit",
        target: &invoice.number.to_string(),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
