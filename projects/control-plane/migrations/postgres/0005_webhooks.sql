-- Addresses that hear about changes. The secret signs the messages, so it has to be readable.
create table webhooks (
    id uuid primary key,
    organization text not null references organizations on delete cascade,
    name text not null,
    url text not null,
    secret text not null,
    -- Empty for all.
    events text[] not null,
    projects text[] not null,
    enabled boolean not null default true,
    created_by text not null,
    created_at timestamptz not null default now(),
    -- Whoever sends a message has the lease. Nobody else sends one before `free_at`.
    lease uuid,
    free_at timestamptz not null default now(),
    -- Since the last success.
    failures integer not null default 0,
    failing_since timestamptz
);
create index on webhooks (organization);
create index on webhooks (free_at) where enabled;

-- Without a foreign key: it would let every change wait for the webhook.
create table webhook_deliveries (
    id bigint generated always as identity primary key,
    -- The id that receivers see. Unlike the number, it is never used again after a restore.
    message uuid not null,
    webhook uuid not null,
    event text not null,
    data jsonb not null,
    created_at timestamptz not null default now(),
    -- Null when nothing more is sent.
    next_at timestamptz default now(),
    attempts integer not null default 0,
    sent_at timestamptz,
    delivered boolean not null default false,
    -- Answer to the last attempt, or why there was none.
    status integer,
    problem text
);
create index on webhook_deliveries (webhook, next_at, id);
create index on webhook_deliveries (webhook, id desc);
create index on webhook_deliveries (created_at);
