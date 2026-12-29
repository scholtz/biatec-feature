use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{
    AccountRecord, Billing, BillingChanges, DayRequests, InvoiceRecord, NewInvoice, Result, Stop,
};

#[async_trait]
impl Billing for Postgres {
    async fn account(&self, organization: &str) -> Result<Option<AccountRecord>> {
        let row = sqlx::query_as(
            "select id, organization, former, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by
             from billing_accounts where organization = $1",
        );
        Ok(row.bind(organization).fetch_optional(&self.pool).await?)
    }

    async fn unbilled_accounts(&self, period: &str) -> Result<Vec<AccountRecord>> {
        let rows = sqlx::query_as(
            "select id, organization, former, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by
             from billing_accounts where billed_through < $1
             order by organization",
        );
        Ok(rows.bind(period).fetch_all(&self.pool).await?)
    }

    async fn requests_between(&self, organization: &str, from: &str, to: &str) -> Result<i64> {
        let sum = sqlx::query_scalar(
            "select coalesce(sum(count), 0)::bigint from api_requests
             where organization = $1 and day >= $2::date and day < $3::date",
        );
        Ok(sum.bind(organization).bind(from).bind(to).fetch_one(&self.pool).await?)
    }

    async fn unaccounted_requests(&self, from: &str) -> Result<Vec<DayRequests>> {
        let rows = sqlx::query_as(
            "select r.organization, r.day::text as day, sum(r.count)::bigint as count
             from api_requests r
             where r.day >= $1::date
                 and exists (select 1 from organizations o where o.key = r.organization)
                 and not exists (select 1 from billing_accounts a
                     where a.organization = r.organization)
             group by r.organization, r.day order by r.organization, r.day",
        );
        Ok(rows.bind(from).fetch_all(&self.pool).await?)
    }

    async fn month_prices(&self, period: &str) -> Result<Option<String>> {
        let row = sqlx::query_scalar("select document from month_prices where period = $1");
        Ok(row.bind(period).fetch_optional(&self.pool).await?)
    }

    async fn keep_month_prices(&self, period: &str, document: &str) -> Result<()> {
        let insert = sqlx::query(
            "insert into month_prices (period, document) values ($1, $2)
             on conflict (period) do nothing",
        );
        insert.bind(period).bind(document).execute(&self.pool).await?;
        Ok(())
    }

    async fn plan_month_prices(&self, period: &str, document: &str) -> Result<()> {
        let upsert = sqlx::query(
            "insert into month_prices (period, document) values ($1, $2)
             on conflict (period) do update set document = excluded.document",
        );
        upsert.bind(period).bind(document).execute(&self.pool).await?;
        Ok(())
    }

    async fn stopped(&self) -> Result<Vec<Stop>> {
        let rows = sqlx::query_as(
            "select organization, until_at from billing_stops order by organization",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn invoices(&self, organization: &str) -> Result<Vec<InvoiceRecord>> {
        let rows = sqlx::query_as(
            "select id, number, account, organization, period, issued_on, due_on, requests,
                 amount_cents, corrects, paid_on, paid_by, document
             from invoices where account in
                 (select id from billing_accounts where organization = $1)
             order by number desc",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn all_invoices(&self) -> Result<Vec<InvoiceRecord>> {
        let rows = sqlx::query_as(
            "select id, number, account, organization, period, issued_on, due_on, requests,
                 amount_cents, corrects, paid_on, paid_by, document
             from invoices order by number desc",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }
}

#[async_trait]
impl BillingChanges for Session {
    async fn save_account(&mut self, account: &AccountRecord) -> Result<()> {
        sqlx::query(
            "insert into billing_accounts (id, organization, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
             on conflict (organization) do update set company = excluded.company,
                 street = excluded.street, city = excluded.city,
                 postal_code = excluded.postal_code, country = excluded.country,
                 registration_id = excluded.registration_id, tax_id = excluded.tax_id,
                 vat_id = excluded.vat_id, email = excluded.email",
        )
        .bind(account.id)
        .bind(&account.organization)
        .bind(&account.company)
        .bind(&account.street)
        .bind(&account.city)
        .bind(&account.postal_code)
        .bind(&account.country)
        .bind(&account.registration_id)
        .bind(&account.tax_id)
        .bind(&account.vat_id)
        .bind(&account.email)
        .bind(&account.accepted_on)
        .bind(&account.accepted_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn billing_account(&mut self, organization: &str) -> Result<Option<AccountRecord>> {
        let row = sqlx::query_as(
            "select id, organization, former, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by
             from billing_accounts where organization = $1",
        );
        Ok(row.bind(organization).fetch_optional(&mut *self.0).await?)
    }

    async fn settle_month(&mut self, account: Uuid, period: &str) -> Result<bool> {
        let settled = sqlx::query(
            "update billing_accounts set billed_through = $1
             where id = $2 and billed_through < $1",
        );
        let settled = settled.bind(period).bind(account).execute(&mut *self.0).await?;
        Ok(settled.rows_affected() == 1)
    }

    async fn forget_account(&mut self, account: Uuid) -> Result<()> {
        let delete = sqlx::query(
            "delete from billing_accounts where id = $1 and former <> ''
                 and not exists (select 1 from invoices where account = $1)",
        );
        delete.bind(account).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn last_invoice_number(&mut self, from: i64, to: i64) -> Result<Option<i64>> {
        let last = sqlx::query_scalar(
            "select max(number) from invoices where number >= $1 and number < $2",
        );
        Ok(last.bind(from).bind(to).fetch_one(&mut *self.0).await?)
    }

    async fn insert_invoice(&mut self, invoice: &NewInvoice<'_>) -> Result<()> {
        sqlx::query(
            "insert into invoices (id, number, account, organization, period, issued_on,
                 due_on, requests, amount_cents, corrects, document)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(invoice.id)
        .bind(invoice.number)
        .bind(invoice.account)
        .bind(invoice.organization)
        .bind(invoice.period)
        .bind(invoice.issued_on)
        .bind(invoice.due_on)
        .bind(invoice.requests)
        .bind(invoice.amount_cents)
        .bind(invoice.corrects)
        .bind(Json(invoice.document))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn invoice(&mut self, id: Uuid) -> Result<Option<InvoiceRecord>> {
        let row = sqlx::query_as(
            "select id, number, account, organization, period, issued_on, due_on, requests,
                 amount_cents, corrects, paid_on, paid_by, document
             from invoices where id = $1",
        );
        Ok(row.bind(id).fetch_optional(&mut *self.0).await?)
    }

    async fn mark_paid(&mut self, id: Uuid, on: &str, by: &str) -> Result<bool> {
        let paid = sqlx::query(
            "update invoices set paid_on = $1, paid_by = $2
             where id = $3 and paid_on = ''",
        );
        let paid = paid.bind(on).bind(by).bind(id).execute(&mut *self.0).await?;
        Ok(paid.rows_affected() == 1)
    }

    async fn set_stopped(&mut self, organization: &str, until: Option<i64>) -> Result<()> {
        sqlx::query("delete from billing_stops where organization = $1")
            .bind(organization)
            .execute(&mut *self.0)
            .await?;
        if let Some(until) = until {
            sqlx::query("insert into billing_stops (organization, until_at) values ($1, $2)")
                .bind(organization)
                .bind(until)
                .execute(&mut *self.0)
                .await?;
        }
        Ok(())
    }

    async fn has_credit(&mut self, number: i64) -> Result<bool> {
        let found = sqlx::query_scalar("select count(*) from invoices where corrects = $1");
        let found: i64 = found.bind(number).fetch_one(&mut *self.0).await?;
        Ok(found > 0)
    }

    async fn set_aside_billing(&mut self, organization: &str, name: &str) -> Result<()> {
        for query in [
            "update billing_accounts set former = organization, organization = $1
             where organization = $2",
            "update api_requests set organization = $1 where organization = $2",
        ] {
            sqlx::query(query).bind(name).bind(organization).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn carry_requests(&mut self, prefix: &str, organization: &str, from: &str) -> Result<()> {
        let pattern = format!("{prefix}%");
        let insert = sqlx::query(
            "insert into api_requests (organization, project, day, count)
             select $1, organization, day, sum(count) from api_requests
             where organization like $2 and day >= $3::date
                 and not exists (select 1 from billing_accounts a
                     where a.organization = api_requests.organization)
             group by organization, day",
        );
        insert.bind(organization).bind(&pattern).bind(from).execute(&mut *self.0).await?;
        let delete = sqlx::query(
            "delete from api_requests
             where organization like $1 and day >= $2::date
                 and not exists (select 1 from billing_accounts a
                     where a.organization = api_requests.organization)",
        );
        delete.bind(&pattern).bind(from).execute(&mut *self.0).await?;
        Ok(())
    }
}
