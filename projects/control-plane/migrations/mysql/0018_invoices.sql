create table invoices (
    id binary(16) primary key,
    number bigint not null unique,
    account binary(16) not null,
    organization varchar(100) not null,
    period varchar(7) not null,
    issued_on varchar(10) not null,
    due_on varchar(10) not null,
    requests bigint not null,
    amount_cents bigint not null,
    corrects bigint not null,
    paid_on varchar(10) not null default '',
    paid_by varchar(400) not null default '',
    document longtext not null check (json_valid(document)),
    -- One invoice for each month, and one credit note for each invoice.
    unique (account, period, corrects),
    key invoices_by_organization (organization)
) collate utf8mb4_0900_bin;
