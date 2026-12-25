-- One installation can serve several organizations. `default` belongs to the
-- operator, and is the only one of a self-hosted installation.
create table organizations (
    key text primary key,
    name text not null,
    -- Whether protected environments need a second person.
    approvals boolean not null default true,
    created_by uuid references users on delete set null,
    -- Set by the operator. Nobody can work in it, and its keys do not work.
    blocked boolean not null default false,
    created_at timestamptz not null default now()
);
insert into organizations (key, name) values ('default', 'Default');

-- The defaults let replicas of the previous version write during an upgrade.
alter table projects add column organization text not null default 'default'
    references organizations on delete cascade;
alter table projects add unique (organization, key);

-- The previous version knows no organizations: for it, an administrator of any
-- of them would be one of the installation. It keeps running during an upgrade
-- and after a rollback, so the old names show it only the roles and tokens of
-- `default`, and it can write only those.
alter table role_bindings rename to organization_roles;
alter table api_tokens rename to organization_tokens;
-- A role or token of one organization cannot name a project of another one.
alter table organization_roles add column organization text not null default 'default'
    references organizations on delete cascade;
alter table organization_roles add foreign key (organization, project)
    references projects (organization, key) on delete cascade;
do $$
declare old_constraint text;
begin
    select conname into strict old_constraint from pg_constraint
    where conrelid = 'organization_roles'::regclass and contype = 'u';
    execute format('alter table organization_roles drop constraint %I', old_constraint);
end $$;
alter table organization_roles add unique nulls not distinct
    (organization, user_id, group_name, role, project, environment);
create index role_bindings_by_user on organization_roles (user_id);

alter table organization_tokens add column organization text not null default 'default'
    references organizations on delete cascade;
alter table organization_tokens add foreign key (organization, project)
    references projects (organization, key) on delete cascade;

-- What the previous version sees.
create view role_bindings as
    select id, user_id, group_name, role, project, environment, created_at
    from organization_roles where organization = 'default';
create view api_tokens as
    select id, name, hash, hint, role, project, environment, created_by, created_at, expires_at
    from organization_tokens where organization = 'default';

-- The organization that a person works in. Null means the first one. A new
-- session starts with the last one of the person.
alter table sessions add column organization text references organizations on delete set null;
alter table users add column last_organization text references organizations on delete set null;

-- Events of experiments, for the daily limit of a project. Without a reference: a
-- project that is deleted and created again continues to count.
create table stored_events (
    project text not null,
    day date not null,
    count bigint not null,
    primary key (project, day)
);

-- A project can have millions of events. They are deleted in the background, so that
-- nobody has to wait for that, neither the administrator nor the reports of edges.
create table erasures (
    id bigint generated always as identity primary key,
    project text,
    experiment uuid,
    at timestamptz not null default clock_timestamp()
);
-- The clock of the database, `at` is the one of the edge.
alter table metric_events add column stored_at timestamptz not null default now();
alter table metric_events alter column stored_at set default clock_timestamp();
alter table metric_events drop constraint metric_events_project_fkey;
alter table exposures drop constraint exposures_experiment_fkey;
create function erase_events() returns trigger language plpgsql as $$
begin
    if tg_table_name = 'projects' then
        insert into erasures (project) values (old.key);
    else
        insert into erasures (experiment) values (old.id);
    end if;
    return null;
end $$;
create trigger erase_events after delete on projects for each row execute function erase_events();
create trigger erase_events after delete on experiments for each row execute function erase_events();

-- Without a reference, because entries outlive what they describe.
alter table audit add column organization text not null default 'default';
create index audit_by_organization on audit (organization, id desc);
-- Which daily limit the entry counts for, 'change' or 'urgent'.
alter table audit add column quota text;
create index audit_by_quota on audit (organization, quota, id desc) where quota is not null;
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
    -- Identity of the creator. The invitation is valid only as long as they are
    -- an administrator.
    creator text not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null default now() + interval '7 days',
    foreign key (organization, project) references projects (organization, key) on delete cascade
);

-- Where a person is a member. Directory groups count only in `default`, and
-- never for local accounts.
-- `person` is the id of a principal, 'user:' or 'token:' and a UUID. `within` is a
-- project and `stage` an environment whose administrators count too, or null.
create function is_administrator(person text, wanted text, within text, stage text)
returns boolean
language sql stable as $$
    select not exists (select 1 from organizations where key = wanted and blocked) and (
    exists (select 1 from organization_roles b join users u on b.user_id = u.id
            or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                and b.group_name = any(u.groups))
        where person = 'user:' || u.id and not u.disabled and b.organization = wanted
          and b.role = 'admin' and (b.project is null or b.project = within)
          and (b.environment is null or b.environment = stage))
    or exists (select 1 from organization_tokens t
        where person = 'token:' || t.id and t.organization = wanted
          and t.role = 'admin' and (t.project is null or t.project = within)
          and (t.environment is null or t.environment = stage)
          and (t.expires_at is null or t.expires_at > now())))
$$;

create function organization_of(person uuid) returns setof text language sql stable as $$
    select distinct b.organization from organization_roles b join users u on u.id = person
    where (b.user_id = person
       or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
           and b.group_name = any (u.groups)))
      and not exists (select 1 from organizations where key = b.organization and blocked)
$$;
