-- Addresses that hear about changes. The secret signs the messages, so it has to be readable.
create table webhooks (
    id uniqueidentifier primary key,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null
        references organizations on delete cascade index webhooks_by_organization,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    url nvarchar(max) collate Latin1_General_100_BIN2 not null,
    secret nvarchar(100) collate Latin1_General_100_BIN2 not null,
    -- Empty for all.
    events nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(events) = 1),
    projects nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(projects) = 1),
    enabled bit not null default 1,
    created_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    created_at datetime2(6) not null default sysutcdatetime(),
    -- Whoever sends a message has the lease. Nobody else sends one before `free_at`.
    lease uniqueidentifier,
    free_at datetime2(6) not null default sysutcdatetime(),
    -- Since the last success.
    failures int not null default 0,
    failing_since datetime2(6),
    index webhooks_by_time (enabled, free_at)
);
go
-- Without a foreign key: it would let every change wait for the webhook.
create table webhook_deliveries (
    id bigint identity primary key,
    -- The id that receivers see. Unlike the number, it is never used again after a restore.
    message uniqueidentifier not null,
    webhook uniqueidentifier not null,
    event nvarchar(100) collate Latin1_General_100_BIN2 not null,
    data nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(data) = 1),
    created_at datetime2(6) not null default sysutcdatetime(),
    -- Null when nothing more is sent.
    next_at datetime2(6) default sysutcdatetime(),
    attempts int not null default 0,
    sent_at datetime2(6),
    delivered bit not null default 0,
    -- Answer to the last attempt, or why there was none.
    status int,
    problem nvarchar(20) collate Latin1_General_100_BIN2,
    index webhook_deliveries_by_time (webhook, next_at, id),
    index webhook_deliveries_by_webhook (webhook, id desc),
    index webhook_deliveries_by_age (created_at)
);
go
alter table webhooks set (lock_escalation = disable);
alter table webhook_deliveries set (lock_escalation = disable);
