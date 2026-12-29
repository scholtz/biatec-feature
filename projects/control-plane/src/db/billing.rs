use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::Result;

/// Billing details and invoices. Days are texts such as `2027-01-31`, months such as
/// `2027-01`.
#[async_trait]
pub trait Billing: Send + Sync {
    async fn account(&self, organization: &str) -> Result<Option<AccountRecord>>;

    /// Those whose month is not settled, also of organizations that are deleted.
    async fn unbilled_accounts(&self, period: &str) -> Result<Vec<AccountRecord>>;

    /// API requests of the organization from the first day on, before the last one.
    async fn requests_between(&self, organization: &str, from: &str, to: &str) -> Result<i64>;

    /// Requests since the day `from`, by organization and day, in order: only of
    /// organizations that exist and have no billing details.
    async fn unaccounted_requests(&self, from: &str) -> Result<Vec<DayRequests>>;

    /// The prices kept for the month, if any.
    async fn month_prices(&self, period: &str) -> Result<Option<String>>;

    /// Keeps the prices of the month, unless it has some already.
    async fn keep_month_prices(&self, period: &str, document: &str) -> Result<()>;

    /// Keeps the prices of a month that has not begun, in place of any kept before.
    async fn plan_month_prices(&self, period: &str, document: &str) -> Result<()>;

    /// Organizations whose evaluations are refused, and until when.
    async fn stopped(&self) -> Result<Vec<Stop>>;

    /// Of the account of the organization, the newest first. Not those of an earlier one
    /// with the same key.
    async fn invoices(&self, organization: &str) -> Result<Vec<InvoiceRecord>>;

    /// Of all organizations, the newest first.
    async fn all_invoices(&self) -> Result<Vec<InvoiceRecord>>;
}

/// Changes of billing, in a transaction. Invoices never change and are never deleted, only
/// marked as paid.
#[async_trait]
pub trait BillingChanges: Send {
    /// Adds the account of the organization, or changes it. The id and who accepted the
    /// terms when stay.
    async fn save_account(&mut self, account: &AccountRecord) -> Result<()>;

    /// As `Billing::account`, in this transaction.
    async fn billing_account(&mut self, organization: &str) -> Result<Option<AccountRecord>>;

    /// Notes that the month of the account is settled, with an invoice or without, and all
    /// before it. False when it is settled already. A settled month is never billed again,
    /// also when the prices change.
    async fn settle_month(&mut self, account: Uuid, period: &str) -> Result<bool>;

    /// Deletes the account of a deleted organization that has no invoice.
    async fn forget_account(&mut self, account: Uuid) -> Result<()>;

    /// The greatest number from `from` on, below `to`.
    async fn last_invoice_number(&mut self, from: i64, to: i64) -> Result<Option<i64>>;

    async fn insert_invoice(&mut self, invoice: &NewInvoice<'_>) -> Result<()>;

    async fn invoice(&mut self, id: Uuid) -> Result<Option<InvoiceRecord>>;

    /// False when there is none that is not paid.
    async fn mark_paid(&mut self, id: Uuid, on: &str, by: &str) -> Result<bool>;

    /// Refuses the evaluations of the organization until this time, or lets them through
    /// again without one. The caller publishes its projects anew.
    async fn set_stopped(&mut self, organization: &str, until: Option<i64>) -> Result<()>;

    /// Whether a credit note corrects the invoice with this number.
    async fn has_credit(&mut self, number: i64) -> Result<bool>;

    /// Before the organization is deleted: its account and request counts go to another
    /// name, so that they are billed and a new organization with the same key starts anew.
    async fn set_aside_billing(&mut self, organization: &str, name: &str) -> Result<()>;

    /// Moves the requests since `from` of set aside organizations whose name starts with
    /// `prefix`, and that no account is billed for, to this organization. Each keeps a row of
    /// its own, with the name in place of the project.
    async fn carry_requests(&mut self, prefix: &str, organization: &str, from: &str) -> Result<()>;
}

#[derive(Debug, Clone)]
pub struct Stop {
    pub organization: String,
    /// Unix time in seconds.
    pub until_at: i64,
}

#[derive(Debug, Clone)]
pub struct DayRequests {
    pub organization: String,
    pub day: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountRecord {
    pub id: Uuid,
    pub organization: String,
    /// The key of a deleted organization, whose account has another name now. Else empty.
    #[serde(skip)]
    pub former: String,
    pub company: String,
    pub street: String,
    pub city: String,
    pub postal_code: String,
    pub country: String,
    pub registration_id: String,
    pub tax_id: String,
    pub vat_id: String,
    pub email: String,
    /// The day the terms were accepted. Requests from then on are billed.
    pub accepted_on: String,
    pub accepted_by: String,
}

pub struct NewInvoice<'a> {
    pub id: Uuid,
    pub number: i64,
    pub account: Uuid,
    pub organization: &'a str,
    pub period: &'a str,
    pub issued_on: &'a str,
    pub due_on: &'a str,
    pub requests: i64,
    pub amount_cents: i64,
    /// The number of the invoice that a credit note corrects, or 0.
    pub corrects: i64,
    pub document: &'a Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct InvoiceRecord {
    pub id: Uuid,
    pub number: i64,
    pub account: Uuid,
    pub organization: String,
    pub period: String,
    pub issued_on: String,
    pub due_on: String,
    pub requests: i64,
    /// Negative on a credit note.
    pub amount_cents: i64,
    pub corrects: i64,
    /// Empty while it is not paid.
    pub paid_on: String,
    pub paid_by: String,
    /// Seller, buyer, lines and notes, as they were when it was issued.
    pub document: Value,
}
