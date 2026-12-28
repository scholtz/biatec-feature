-- Billing details and invoices of the hosted service. No references to organizations:
-- invoices have to be kept when an organization is deleted. Days are texts such as
-- 2027-01-31, months such as 2027-01.
create table billing_accounts (
    id uniqueidentifier primary key,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null unique,
    company nvarchar(400) collate Latin1_General_100_BIN2 not null,
    street nvarchar(400) collate Latin1_General_100_BIN2 not null,
    city nvarchar(200) collate Latin1_General_100_BIN2 not null,
    postal_code nvarchar(40) collate Latin1_General_100_BIN2 not null,
    country nvarchar(2) collate Latin1_General_100_BIN2 not null,
    registration_id nvarchar(60) collate Latin1_General_100_BIN2 not null,
    tax_id nvarchar(60) collate Latin1_General_100_BIN2 not null,
    vat_id nvarchar(60) collate Latin1_General_100_BIN2 not null,
    email nvarchar(508) collate Latin1_General_100_BIN2 not null,
    accepted_on nvarchar(10) collate Latin1_General_100_BIN2 not null,
    accepted_by nvarchar(800) collate Latin1_General_100_BIN2 not null,
    -- The key of the organization, once it is deleted and `organization` is another name.
    former nvarchar(100) collate Latin1_General_100_BIN2 not null default '',
    -- The last month that is settled, with an invoice or without. Empty before the first.
    billed_through nvarchar(7) collate Latin1_General_100_BIN2 not null default ''
);
create table invoices (
    id uniqueidentifier primary key,
    number bigint not null unique,
    account uniqueidentifier not null,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null,
    period nvarchar(7) collate Latin1_General_100_BIN2 not null,
    issued_on nvarchar(10) collate Latin1_General_100_BIN2 not null,
    due_on nvarchar(10) collate Latin1_General_100_BIN2 not null,
    requests bigint not null,
    amount_cents bigint not null,
    corrects bigint not null,
    paid_on nvarchar(10) collate Latin1_General_100_BIN2 not null default '',
    paid_by nvarchar(800) collate Latin1_General_100_BIN2 not null default '',
    document nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(document) = 1),
    -- One invoice for each month, and one credit note for each invoice.
    unique (account, period, corrects)
);
create index invoices_by_organization on invoices (organization);
