-- Groups that the identity provider manages, over SCIM.
create table provisioned_groups (
    id uuid primary key,
    display_name text not null,
    -- The name in lower case, as roles are given to it.
    key text not null unique,
    external_id text unique,
    -- Roles can be given to this id as well, which is what the tokens of Entra ID contain.
    external_key text,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create index on provisioned_groups (created_at, id);
create table provisioned_members (
    group_id uuid references provisioned_groups on delete cascade,
    user_id uuid references provisioned_users on delete cascade,
    primary key (group_id, user_id)
);
create index on provisioned_members (user_id);
-- Whether the person has ever been in one. From then on the groups of the token do not count,
-- also when the provider deletes the user and creates it again.
alter table users add column grouped boolean not null default false;
