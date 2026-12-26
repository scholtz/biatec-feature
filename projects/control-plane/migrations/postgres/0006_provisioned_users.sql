-- Accounts that the identity provider manages, over SCIM.
create table provisioned_users (
    -- What the identity provider knows it by. It can belong to another account later.
    id uuid primary key,
    person uuid not null unique references users on delete cascade,
    -- The name in lower case.
    key text not null unique,
    -- As the identity provider sent them.
    attributes jsonb not null,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create index on provisioned_users (created_at, id);
