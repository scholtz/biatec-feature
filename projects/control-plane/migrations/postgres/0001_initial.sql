create table environments (
    key text primary key,
    name text not null,
    protected boolean not null default false,
    position integer not null default 0,
    created_at timestamptz not null default now()
);

create table projects (
    key text primary key,
    name text not null,
    description text not null default '',
    created_at timestamptz not null default now()
);

create table flags (
    project text not null references projects on delete cascade,
    key text not null,
    type text not null check (type in ('boolean', 'string', 'number', 'object')),
    kind text not null check (kind in ('release', 'experiment', 'ops', 'permission')),
    description text not null default '',
    owner text not null default '',
    tags text[] not null default '{}',
    variants jsonb not null,
    client_visible boolean not null default false,
    archived boolean not null default false,
    version bigint not null default 1,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    primary key (project, key)
);

create table flag_configs (
    project text not null,
    flag text not null,
    environment text not null references environments on delete cascade,
    config jsonb not null,
    version bigint not null default 1,
    updated_at timestamptz not null default now(),
    updated_by text not null,
    primary key (project, flag, environment),
    foreign key (project, flag) references flags on delete cascade
);

create table segments (
    project text not null references projects on delete cascade,
    key text not null,
    name text not null,
    description text not null default '',
    rule jsonb not null,
    version bigint not null default 1,
    updated_at timestamptz not null default now(),
    primary key (project, key)
);

create table experiments (
    id uuid primary key default gen_random_uuid(),
    project text not null,
    key text not null,
    name text not null,
    hypothesis text not null default '',
    environment text not null references environments on delete cascade,
    flag text not null,
    control_variant text not null,
    metrics jsonb not null,
    status text not null default 'draft' check (status in ('draft', 'running', 'stopped')),
    allocation jsonb,
    created_at timestamptz not null default now(),
    started_at timestamptz,
    stopped_at timestamptz,
    unique (project, key),
    foreign key (project, flag) references flags on delete cascade
);
create unique index experiments_one_running on experiments (project, flag, environment)
    where status = 'running';

create table sdk_keys (
    id uuid primary key default gen_random_uuid(),
    project text not null references projects on delete cascade,
    environment text not null references environments on delete cascade,
    kind text not null check (kind in ('server', 'client')),
    name text not null,
    hash bytea not null unique,
    hint text not null,
    created_by text not null,
    created_at timestamptz not null default now()
);

create table edge_keys (
    id uuid primary key default gen_random_uuid(),
    environment text not null references environments on delete cascade,
    name text not null,
    hash bytea not null unique,
    hint text not null,
    created_by text not null,
    created_at timestamptz not null default now()
);

create table snapshots (
    project text not null references projects on delete cascade,
    environment text not null references environments on delete cascade,
    revision bigint not null,
    schema_version integer not null,
    checksum bytea not null,
    content bytea not null,
    created_at timestamptz not null default now(),
    primary key (project, environment, revision)
);

create table users (
    id uuid primary key default gen_random_uuid(),
    provider text not null check (provider in ('local', 'ldap', 'oidc')),
    external_id text not null,
    username text not null,
    display_name text not null default '',
    password_hash text,
    groups text[] not null default '{}',
    disabled boolean not null default false,
    created_at timestamptz not null default now(),
    last_login_at timestamptz,
    unique (provider, external_id)
);

create table sessions (
    hash bytea primary key,
    user_id uuid not null references users on delete cascade,
    expires_at timestamptz not null
);

create table login_failures (
    username text not null,
    at timestamptz not null default now()
);
create index login_failures_by_name on login_failures (username, at);

create table oidc_flows (
    state_hash bytea primary key,
    verifier text not null,
    nonce text not null,
    expires_at timestamptz not null
);

create table role_bindings (
    id uuid primary key default gen_random_uuid(),
    user_id uuid references users on delete cascade,
    group_name text,
    role text not null check (role in ('viewer', 'editor', 'approver', 'admin')),
    project text references projects on delete cascade,
    environment text references environments on delete cascade,
    created_at timestamptz not null default now(),
    check ((user_id is null) <> (group_name is null)),
    unique nulls not distinct (user_id, group_name, role, project, environment)
);

create table api_tokens (
    id uuid primary key default gen_random_uuid(),
    name text not null,
    hash bytea not null unique,
    hint text not null,
    role text not null check (role in ('viewer', 'editor', 'approver', 'admin')),
    project text references projects on delete cascade,
    environment text references environments on delete cascade,
    created_by text not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz
);

create table change_requests (
    id uuid primary key default gen_random_uuid(),
    project text not null references projects on delete cascade,
    title text not null,
    change jsonb not null,
    status text not null default 'open'
        check (status in ('open', 'applied', 'rejected', 'cancelled')),
    author_id text not null,
    author text not null,
    reviewer text,
    comment text not null default '',
    created_at timestamptz not null default now(),
    resolved_at timestamptz
);

create table audit (
    id bigint generated always as identity primary key,
    at timestamptz not null default now(),
    actor text not null,
    action text not null,
    project text,
    environment text,
    target text not null,
    before jsonb,
    after jsonb
);
create index audit_by_project on audit (project, id desc);

create function audit_is_append_only() returns trigger language plpgsql as $$
begin
    raise exception 'the audit log is append-only';
end $$;
create trigger audit_append_only before update or delete on audit
    for each statement execute function audit_is_append_only();

create table edges (
    environment text not null references environments on delete cascade,
    instance_id text not null,
    version text not null,
    revisions jsonb not null,
    last_error text not null,
    seen_at timestamptz not null default now(),
    primary key (environment, instance_id)
);

create table event_batches (
    id uuid primary key,
    at timestamptz not null default now()
);

create table exposures (
    experiment uuid not null references experiments on delete cascade,
    unit text not null,
    variant text not null,
    multiple boolean not null default false,
    first_at timestamptz not null,
    primary key (experiment, unit)
);

create table metric_events (
    project text not null references projects on delete cascade,
    environment text not null references environments on delete cascade,
    name text not null,
    unit text not null,
    value double precision not null,
    at timestamptz not null
);
create index metric_events_lookup on metric_events (project, environment, name, unit, at);

create table usage (
    project text not null references projects on delete cascade,
    environment text not null references environments on delete cascade,
    flag text not null,
    variant text not null,
    day date not null,
    count bigint not null,
    primary key (project, environment, flag, day, variant)
);
