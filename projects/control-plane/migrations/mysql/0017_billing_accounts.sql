-- Billing details and invoices of the hosted service. No references to organizations:
-- invoices have to be kept when an organization is deleted. Days are texts such as
-- 2027-01-31, months such as 2027-01.
create table billing_accounts (
    id binary(16) primary key,
    organization varchar(100) not null unique,
    company varchar(200) not null,
    street varchar(200) not null,
    city varchar(100) not null,
    postal_code varchar(20) not null,
    country varchar(2) not null,
    registration_id varchar(30) not null,
    tax_id varchar(30) not null,
    vat_id varchar(30) not null,
    email varchar(254) not null,
    accepted_on varchar(10) not null,
    accepted_by varchar(400) not null,
    -- The key of the organization, once it is deleted and `organization` is another name.
    former varchar(100) not null default '',
    -- The last month that is settled, with an invoice or without. Empty before the first.
    billed_through varchar(7) not null default ''
) collate utf8mb4_0900_bin;
