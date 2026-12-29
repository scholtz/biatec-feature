use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{
    AccountRecord, Billing, BillingChanges, DayRequests, InvoiceRecord, NewInvoice, Result, Stop,
};

#[async_trait]
impl Billing for SqlServer {
    async fn account(&self, organization: &str) -> Result<Option<AccountRecord>> {
        let row = sql(
            "select id, organization, former, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by
             from billing_accounts where organization = @P1",
        );
        row.bind(organization).optional(&mut self.connection().await?).await
    }

    async fn unbilled_accounts(&self, period: &str) -> Result<Vec<AccountRecord>> {
        let rows = sql(
            "select id, organization, former, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by
             from billing_accounts where billed_through < @P1
             order by organization",
        );
        rows.bind(period).all(&mut self.connection().await?).await
    }

    async fn requests_between(&self, organization: &str, from: &str, to: &str) -> Result<i64> {
        let sum = sql("select cast(isnull(sum(count), 0) as bigint) from api_requests
             where organization = @P1 and day >= @P2 and day < @P3");
        let sum = sum.bind(organization).bind(from).bind(to);
        sum.one(&mut self.connection().await?).await
    }

    async fn unaccounted_requests(&self, from: &str) -> Result<Vec<DayRequests>> {
        let rows = sql("select r.organization, convert(nchar(10), r.day, 23) as day,
                 cast(sum(r.count) as bigint) as count
             from api_requests r
             where r.day >= @P1
                 and exists (select 1 from organizations o where o.[key] = r.organization)
                 and not exists (select 1 from billing_accounts a
                     where a.organization = r.organization)
             group by r.organization, r.day order by r.organization, r.day");
        rows.bind(from).all(&mut self.connection().await?).await
    }

    async fn month_prices(&self, period: &str) -> Result<Option<String>> {
        let row = sql("select document from month_prices where period = @P1");
        row.bind(period).optional(&mut self.connection().await?).await
    }

    async fn keep_month_prices(&self, period: &str, document: &str) -> Result<()> {
        // Two replicas at the same moment: the lock of the key makes the second one wait.
        let insert = sql("insert into month_prices (period, document)
             select @P1, @P2 where not exists
                 (select 1 from month_prices with (updlock, holdlock) where period = @P1)");
        insert.bind(period).bind(document).run(&mut self.connection().await?).await?;
        Ok(())
    }

    async fn plan_month_prices(&self, period: &str, document: &str) -> Result<()> {
        sql("merge month_prices with (holdlock) as t
             using (select @P1 as period) as s on t.period = s.period
             when matched then update set document = @P2
             when not matched then insert (period, document) values (@P1, @P2);")
        .bind(period)
        .bind(document)
        .run(&mut self.connection().await?)
        .await?;
        Ok(())
    }

    async fn stopped(&self) -> Result<Vec<Stop>> {
        let rows = sql("select organization, until_at from billing_stops order by organization");
        rows.all(&mut self.connection().await?).await
    }

    async fn invoices(&self, organization: &str) -> Result<Vec<InvoiceRecord>> {
        let rows =
            sql("select id, number, account, organization, period, issued_on, due_on, requests,
                 amount_cents, corrects, paid_on, paid_by, document
             from invoices where account in
                 (select id from billing_accounts where organization = @P1)
             order by number desc");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn all_invoices(&self) -> Result<Vec<InvoiceRecord>> {
        let rows =
            sql("select id, number, account, organization, period, issued_on, due_on, requests,
                 amount_cents, corrects, paid_on, paid_by, document
             from invoices order by number desc");
        rows.all(&mut self.connection().await?).await
    }
}

#[async_trait]
impl BillingChanges for Session {
    async fn save_account(&mut self, account: &AccountRecord) -> Result<()> {
        // Two saves at the same moment: the lock of the key makes the second one an update.
        sql("merge billing_accounts with (holdlock) as t
             using (select @P2 as organization) as s on t.organization = s.organization
             when matched then update set company = @P3, street = @P4, city = @P5,
                 postal_code = @P6, country = @P7, registration_id = @P8, tax_id = @P9,
                 vat_id = @P10, email = @P11
             when not matched then insert (id, organization, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by)
                 values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10, @P11, @P12, @P13);")
        .bind(account.id)
        .bind(account.organization.as_str())
        .bind(Text(&account.company))
        .bind(Text(&account.street))
        .bind(Text(&account.city))
        .bind(Text(&account.postal_code))
        .bind(account.country.as_str())
        .bind(Text(&account.registration_id))
        .bind(Text(&account.tax_id))
        .bind(Text(&account.vat_id))
        .bind(Text(&account.email))
        .bind(account.accepted_on.as_str())
        .bind(Text(&account.accepted_by))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn billing_account(&mut self, organization: &str) -> Result<Option<AccountRecord>> {
        let row = sql(
            "select id, organization, former, company, street, city, postal_code, country, registration_id,
                 tax_id, vat_id, email, accepted_on, accepted_by
             from billing_accounts where organization = @P1",
        );
        row.bind(organization).optional(&mut self.db).await
    }

    async fn settle_month(&mut self, account: Uuid, period: &str) -> Result<bool> {
        let settled = sql("update billing_accounts set billed_through = @P1
             where id = @P2 and billed_through < @P1");
        Ok(settled.bind(period).bind(account).run(&mut self.db).await? == 1)
    }

    async fn forget_account(&mut self, account: Uuid) -> Result<()> {
        sql("delete from billing_accounts where id = @P1 and former <> ''
             and not exists (select 1 from invoices where account = @P1)")
        .bind(account)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn last_invoice_number(&mut self, from: i64, to: i64) -> Result<Option<i64>> {
        let last = sql("select isnull(max(number), 0) from invoices
             where number >= @P1 and number < @P2");
        let last: i64 = last.bind(from).bind(to).one(&mut self.db).await?;
        Ok((last > 0).then_some(last))
    }

    async fn insert_invoice(&mut self, invoice: &NewInvoice<'_>) -> Result<()> {
        sql("insert into invoices (id, number, account, organization, period, issued_on,
                 due_on, requests, amount_cents, corrects, document)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10, @P11)")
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
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn invoice(&mut self, id: Uuid) -> Result<Option<InvoiceRecord>> {
        let row =
            sql("select id, number, account, organization, period, issued_on, due_on, requests,
                 amount_cents, corrects, paid_on, paid_by, document
             from invoices with (updlock) where id = @P1");
        row.bind(id).optional(&mut self.db).await
    }

    async fn mark_paid(&mut self, id: Uuid, on: &str, by: &str) -> Result<bool> {
        let paid = sql("update invoices set paid_on = @P1, paid_by = @P2
             where id = @P3 and paid_on = ''");
        Ok(paid.bind(on).bind(Text(by)).bind(id).run(&mut self.db).await? == 1)
    }

    async fn set_stopped(&mut self, organization: &str, until: Option<i64>) -> Result<()> {
        sql("delete from billing_stops where organization = @P1")
            .bind(organization)
            .run(&mut self.db)
            .await?;
        if let Some(until) = until {
            let insert = sql("insert into billing_stops (organization, until_at)
                 values (@P1, @P2)");
            insert.bind(organization).bind(until).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn has_credit(&mut self, number: i64) -> Result<bool> {
        let found = sql("select cast(count(*) as bigint) from invoices where corrects = @P1");
        let found: i64 = found.bind(number).one(&mut self.db).await?;
        Ok(found > 0)
    }

    async fn set_aside_billing(&mut self, organization: &str, name: &str) -> Result<()> {
        for query in [
            "update billing_accounts set former = organization, organization = @P1
             where organization = @P2",
            "update api_requests set organization = @P1 where organization = @P2",
        ] {
            sql(query).bind(name).bind(organization).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn carry_requests(&mut self, prefix: &str, organization: &str, from: &str) -> Result<()> {
        let pattern = format!("{prefix}%");
        let insert = sql("insert into api_requests (organization, project, day, count)
             select @P1, organization, day, sum(count) from api_requests
             where organization like @P2 and day >= @P3
                 and not exists (select 1 from billing_accounts a
                     where a.organization = api_requests.organization)
             group by organization, day");
        insert.bind(organization).bind(&pattern).bind(from).run(&mut self.db).await?;
        let delete = sql("delete from api_requests
             where organization like @P1 and day >= @P2
                 and not exists (select 1 from billing_accounts a
                     where a.organization = api_requests.organization)");
        delete.bind(&pattern).bind(from).run(&mut self.db).await?;
        Ok(())
    }
}
