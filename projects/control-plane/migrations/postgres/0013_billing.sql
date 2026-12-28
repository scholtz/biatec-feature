-- Billing details and invoices of the hosted service. No references to organizations:
-- invoices have to be kept when an organization is deleted. Days are texts such as
-- 2027-01-31, months such as 2027-01.
create table billing_accounts (
    id uuid primary key,
    organization text not null unique,
    company text not null,
    street text not null,
    city text not null,
    postal_code text not null,
    country text not null,
    registration_id text not null,
    tax_id text not null,
    vat_id text not null,
    email text not null,
    accepted_on text not null,
    accepted_by text not null,
    -- The key of the organization, once it is deleted and `organization` is another name.
    former text not null default '',
    -- The last month that is settled, with an invoice or without. Empty before the first.
    billed_through text not null default ''
);
create table invoices (
    id uuid primary key,
    number bigint not null unique,
    account uuid not null,
    organization text not null,
    period text not null,
    issued_on text not null,
    due_on text not null,
    requests bigint not null,
    amount_cents bigint not null,
    corrects bigint not null,
    paid_on text not null default '',
    paid_by text not null default '',
    document jsonb not null,
    -- One invoice for each month, and one credit note for each invoice.
    unique (account, period, corrects)
);
create index invoices_by_organization on invoices (organization);
