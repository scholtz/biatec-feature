-- One installation can serve several organizations. `default` belongs to the
-- operator, and is the only one of a self-hosted installation.
create table organizations (
    key text primary key,
    name text not null,
    -- Whether protected environments need a second person.
    approvals boolean not null default true,
    created_by uuid references users on delete set null,
    created_at timestamptz not null default now()
);
insert into organizations (key, name) values ('default', 'Default');

-- The defaults let replicas of the previous version write during an upgrade.
alter table projects add column organization text not null default 'default'
    references organizations on delete cascade;
alter table projects add unique (organization, key);

-- A role or token of one organization cannot name a project of another one.
alter table role_bindings add column organization text not null default 'default'
    references organizations on delete cascade;
alter table role_bindings add foreign key (organization, project)
    references projects (organization, key) on delete cascade;
do $$
declare old_constraint text;
begin
    select conname into strict old_constraint from pg_constraint
    where conrelid = 'role_bindings'::regclass and contype = 'u';
    execute format('alter table role_bindings drop constraint %I', old_constraint);
end $$;
alter table role_bindings add unique nulls not distinct
    (organization, user_id, group_name, role, project, environment);
create index role_bindings_by_user on role_bindings (user_id);

alter table api_tokens add column organization text not null default 'default'
    references organizations on delete cascade;
alter table api_tokens add foreign key (organization, project)
    references projects (organization, key) on delete cascade;

-- The organization that a person works in. Null means the first one.
alter table sessions add column organization text references organizations on delete set null;

-- Without a reference, because entries outlive what they describe.
alter table audit add column organization text not null default 'default';
create index audit_by_organization on audit (organization, id desc);
create or replace function audit_is_append_only() returns trigger language plpgsql as $$
begin
    -- Only deleting a whole organization sets this, for its transaction.
    if tg_op = 'DELETE' and current_setting('biatec.erase', true) = 'on' then
        return null;
    end if;
    raise exception 'the audit log is append-only';
end $$;

alter table users drop constraint users_provider_check;
alter table users add constraint users_provider_check
    check (provider in ('local', 'ldap', 'oidc', 'github'));

create table invitations (
    id uuid primary key default gen_random_uuid(),
    organization text not null references organizations on delete cascade,
    hash bytea not null unique,
    role text not null check (role in ('viewer', 'editor', 'approver', 'admin')),
    project text,
    created_by text not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null default now() + interval '7 days',
    foreign key (organization, project) references projects (organization, key) on delete cascade
);

-- Where a person is a member. Directory groups count only in `default`, and
-- never for local accounts.
create function organization_of(person uuid) returns setof text language sql stable as $$
    select distinct b.organization from role_bindings b join users u on u.id = person
    where b.user_id = person
       or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
           and b.group_name = any (u.groups))
$$;
