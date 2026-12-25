-- The same tables as in PostgreSQL. What differs has a comment. Batches end with `go`,
-- because some statements have to be alone in theirs.
--
-- Every text names its collation: that of the database may ignore the case. It still
-- ignores spaces at the end, so what is not a key of ours is compared as bytes.
--
-- Nothing cascades. SQL Server refuses that when two ways lead to the same table, as from an
-- organization to its roles and to the roles in its projects. The statements that delete
-- something delete what belongs to it first.
create table organizations (
    [key] nvarchar(100) collate Latin1_General_100_BIN2 primary key,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    approvals bit not null default 1,
    created_by uniqueidentifier index organizations_by_creator,
    blocked bit not null default 0,
    created_at datetime2(6) not null default sysutcdatetime()
);
insert into organizations ([key], name) values ('default', 'Default');

create table users (
    id uniqueidentifier primary key default newid(),
    provider nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (provider in ('local', 'ldap', 'oidc', 'github')),
    external_id nvarchar(700) collate Latin1_General_100_BIN2 not null,
    external_bytes as cast(external_id as varbinary(1400)) persisted,
    username nvarchar(max) collate Latin1_General_100_BIN2 not null,
    display_name nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    password_hash nvarchar(max) collate Latin1_General_100_BIN2,
    groups nvarchar(max) collate Latin1_General_100_BIN2 not null default '[]'
        check (isjson(groups) = 1),
    disabled bit not null default 0,
    created_at datetime2(6) not null default sysutcdatetime(),
    last_login_at datetime2(6),
    last_organization nvarchar(100) collate Latin1_General_100_BIN2
        references organizations index users_by_last_organization,
    unique nonclustered (provider, external_bytes)
);
alter table organizations add foreign key (created_by) references users;

create table environments (
    [key] nvarchar(100) collate Latin1_General_100_BIN2 primary key,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    protected bit not null default 0,
    position int not null default 0,
    created_at datetime2(6) not null default sysutcdatetime()
);

create table projects (
    -- An organization, a dot and a key.
    [key] nvarchar(201) collate Latin1_General_100_BIN2 primary key,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    description nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null default 'default'
        references organizations,
    created_at datetime2(6) not null default sysutcdatetime(),
    unique (organization, [key])
);

create table flags (
    project nvarchar(201) collate Latin1_General_100_BIN2 not null references projects,
    [key] nvarchar(200) collate Latin1_General_100_BIN2 not null,
    type nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (type in ('boolean', 'string', 'number', 'object')),
    kind nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (kind in ('release', 'experiment', 'ops', 'permission')),
    description nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    owner nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    tags nvarchar(max) collate Latin1_General_100_BIN2 not null default '[]'
        check (isjson(tags) = 1),
    variants nvarchar(max) collate Latin1_General_100_BIN2 not null
        check (isjson(variants) = 1),
    client_visible bit not null default 0,
    archived bit not null default 0,
    version bigint not null default 1,
    metadata nvarchar(max) collate Latin1_General_100_BIN2 not null default '{}'
        check (isjson(metadata) = 1),
    created_at datetime2(6) not null default sysutcdatetime(),
    updated_at datetime2(6) not null default sysutcdatetime(),
    primary key (project, [key])
);

-- A clustered index has at most 900 bytes, any other one 1700. So the rows are in the order
-- of a shorter one.
create table flag_configs (
    project nvarchar(201) collate Latin1_General_100_BIN2 not null,
    flag nvarchar(200) collate Latin1_General_100_BIN2 not null,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        references environments index flag_configs_by_environment,
    config nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(config) = 1),
    version bigint not null default 1,
    updated_at datetime2(6) not null default sysutcdatetime(),
    updated_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    primary key nonclustered (project, flag, environment),
    index flag_configs_by_flag clustered (project, flag),
    foreign key (project, flag) references flags
);

create table segments (
    project nvarchar(201) collate Latin1_General_100_BIN2 not null references projects,
    [key] nvarchar(100) collate Latin1_General_100_BIN2 not null,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    description nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    [rule] nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson([rule]) = 1),
    version bigint not null default 1,
    updated_at datetime2(6) not null default sysutcdatetime(),
    primary key (project, [key])
);

create table experiments (
    id uniqueidentifier primary key default newid(),
    project nvarchar(201) collate Latin1_General_100_BIN2 not null,
    [key] nvarchar(100) collate Latin1_General_100_BIN2 not null,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    hypothesis nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        references environments index experiments_by_environment,
    flag nvarchar(200) collate Latin1_General_100_BIN2 not null,
    control_variant nvarchar(100) collate Latin1_General_100_BIN2 not null,
    metrics nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(metrics) = 1),
    status nvarchar(20) collate Latin1_General_100_BIN2 not null default 'draft'
        check (status in ('draft', 'running', 'stopped')),
    allocation nvarchar(max) collate Latin1_General_100_BIN2 check (isjson(allocation) = 1),
    created_at datetime2(6) not null default sysutcdatetime(),
    started_at datetime2(6),
    stopped_at datetime2(6),
    unique (project, [key]),
    foreign key (project, flag) references flags,
    index experiments_by_flag (project, flag)
);
create unique index experiments_one_running on experiments (project, flag, environment)
    where status = 'running';

create table sdk_keys (
    id uniqueidentifier primary key,
    project nvarchar(201) collate Latin1_General_100_BIN2 not null
        references projects index sdk_keys_by_project,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        references environments index sdk_keys_by_environment,
    kind nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (kind in ('server', 'client')),
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    hash varbinary(32) not null unique,
    hint nvarchar(max) collate Latin1_General_100_BIN2 not null,
    created_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    created_at datetime2(6) not null default sysutcdatetime()
);

create table edge_keys (
    id uniqueidentifier primary key,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        references environments index edge_keys_by_environment,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    hash varbinary(32) not null unique,
    hint nvarchar(max) collate Latin1_General_100_BIN2 not null,
    created_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    created_at datetime2(6) not null default sysutcdatetime()
);

create table snapshots (
    project nvarchar(201) collate Latin1_General_100_BIN2 not null references projects,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        references environments index snapshots_by_environment,
    revision bigint not null,
    schema_version int not null,
    checksum varbinary(32) not null,
    content varbinary(max) not null,
    created_at datetime2(6) not null default sysutcdatetime(),
    primary key (project, environment, revision)
);

create table sessions (
    hash varbinary(32) primary key,
    user_id uniqueidentifier not null references users index sessions_by_person,
    expires_at datetime2(6) not null,
    organization nvarchar(100) collate Latin1_General_100_BIN2
        references organizations index sessions_by_organization
);

create table login_failures (
    id bigint identity primary key,
    username nvarchar(max) collate Latin1_General_100_BIN2 not null,
    -- A name can be longer than an index allows.
    username_hash as cast(hashbytes('SHA2_256', username) as binary(32)) persisted,
    at datetime2(6) not null default sysutcdatetime(),
    index login_failures_by_name (username_hash, at)
);

create table oidc_flows (
    state_hash varbinary(32) primary key,
    verifier nvarchar(max) collate Latin1_General_100_BIN2 not null,
    nonce nvarchar(max) collate Latin1_General_100_BIN2 not null,
    expires_at datetime2(6) not null
);

create table organization_roles (
    id uniqueidentifier primary key default newid(),
    user_id uniqueidentifier references users index organization_roles_by_person,
    group_name nvarchar(700) collate Latin1_General_100_BIN2,
    role nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (role in ('viewer', 'editor', 'approver', 'admin')),
    project nvarchar(201) collate Latin1_General_100_BIN2,
    environment nvarchar(100) collate Latin1_General_100_BIN2
        references environments index organization_roles_by_environment,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null default 'default'
        references organizations,
    created_at datetime2(6) not null default sysutcdatetime(),
    -- All values together are longer than an index allows. The name of a group comes last,
    -- as only it can contain the character between them.
    everything as cast(hashbytes('SHA2_256', concat(
        organization, '|', cast(user_id as nvarchar(36)), '|', role, '|', project, '|',
        environment, '|', group_name)) as binary(32)) persisted unique,
    check ((user_id is null and group_name is not null)
        or (user_id is not null and group_name is null)),
    foreign key (organization, project) references projects (organization, [key]),
    index organization_roles_by_project (organization, project)
);

create table organization_tokens (
    id uniqueidentifier primary key,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    hash varbinary(32) not null unique,
    hint nvarchar(max) collate Latin1_General_100_BIN2 not null,
    role nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (role in ('viewer', 'editor', 'approver', 'admin')),
    project nvarchar(201) collate Latin1_General_100_BIN2,
    environment nvarchar(100) collate Latin1_General_100_BIN2
        references environments index organization_tokens_by_environment,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null default 'default'
        references organizations,
    created_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    created_at datetime2(6) not null default sysutcdatetime(),
    expires_at datetime2(6),
    foreign key (organization, project) references projects (organization, [key]),
    index organization_tokens_by_project (organization, project)
);

create table invitations (
    id uniqueidentifier primary key,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null references organizations,
    hash varbinary(32) not null unique,
    role nvarchar(20) collate Latin1_General_100_BIN2 not null
        check (role in ('viewer', 'editor', 'approver', 'admin')),
    project nvarchar(201) collate Latin1_General_100_BIN2,
    created_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    creator nvarchar(100) collate Latin1_General_100_BIN2 not null,
    created_at datetime2(6) not null default sysutcdatetime(),
    expires_at datetime2(6) not null default dateadd(day, 7, sysutcdatetime()),
    foreign key (organization, project) references projects (organization, [key]),
    index invitations_by_project (organization, project)
);

create table change_requests (
    id uniqueidentifier primary key default newid(),
    project nvarchar(201) collate Latin1_General_100_BIN2 not null
        references projects index change_requests_by_project,
    title nvarchar(max) collate Latin1_General_100_BIN2 not null,
    change nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(change) = 1),
    status nvarchar(20) collate Latin1_General_100_BIN2 not null default 'open'
        check (status in ('open', 'applied', 'rejected', 'cancelled')),
    author_id nvarchar(100) collate Latin1_General_100_BIN2 not null,
    author nvarchar(max) collate Latin1_General_100_BIN2 not null,
    reviewer nvarchar(max) collate Latin1_General_100_BIN2,
    comment nvarchar(max) collate Latin1_General_100_BIN2 not null default '',
    created_at datetime2(6) not null default sysutcdatetime(),
    resolved_at datetime2(6)
);

create table audit (
    id bigint identity primary key,
    at datetime2(6) not null default sysutcdatetime(),
    actor nvarchar(max) collate Latin1_General_100_BIN2 not null,
    action nvarchar(100) collate Latin1_General_100_BIN2 not null,
    project nvarchar(201) collate Latin1_General_100_BIN2,
    environment nvarchar(100) collate Latin1_General_100_BIN2,
    target nvarchar(max) collate Latin1_General_100_BIN2 not null,
    before nvarchar(max) collate Latin1_General_100_BIN2 check (isjson(before, value) = 1),
    after nvarchar(max) collate Latin1_General_100_BIN2 check (isjson(after, value) = 1),
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null default 'default',
    quota nvarchar(20) collate Latin1_General_100_BIN2,
    -- Characters. Large documents would have to be read to get their size.
    size as isnull(datalength(before), 0) / 2 + isnull(datalength(after), 0) / 2 persisted,
    index audit_by_project (project, id desc),
    index audit_by_organization (organization, id desc) include (at, size),
    index audit_by_quota (organization, quota, id desc) include (at)
);

-- An organization whose history may be deleted. The row exists only inside of the
-- transaction that does it.
create table erasing (
    organization nvarchar(100) collate Latin1_General_100_BIN2 primary key
);
go
create trigger audit_is_append_only on audit after update, delete as
begin
    set nocount on;
    if exists (select 1 from inserted) or exists (
        select 1 from deleted d
        where not exists (select 1 from erasing where organization = d.organization))
        throw 50001, 'the audit log is append-only', 1;
end;
go
create table edges (
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null references environments,
    -- 200 characters, of which some need two places.
    instance_id nvarchar(400) collate Latin1_General_100_BIN2 not null,
    version nvarchar(max) collate Latin1_General_100_BIN2 not null,
    revisions nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(revisions) = 1),
    last_error nvarchar(max) collate Latin1_General_100_BIN2 not null,
    seen_at datetime2(6) not null default sysutcdatetime(),
    primary key nonclustered (environment, instance_id)
);

create table event_batches (
    id uniqueidentifier primary key,
    at datetime2(6) not null default sysutcdatetime()
);

-- What applications send is stored as UTF-8 bytes, so that a space at the end makes a
-- difference.
create table exposures (
    experiment uniqueidentifier not null,
    unit varbinary(700) not null,
    variant varbinary(100) not null,
    multiple bit not null default 0,
    first_at datetime2(6) not null,
    primary key (experiment, unit)
);

-- The environment is no foreign key here and in `usage`: there can be too much to delete it
-- together with the environment, so `erasures` has it too.
create table metric_events (
    id bigint identity primary key,
    project nvarchar(201) collate Latin1_General_100_BIN2 not null,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null,
    name varbinary(100) not null,
    unit varbinary(700) not null,
    value float not null,
    at datetime2(6) not null,
    stored_at datetime2(6) not null default sysutcdatetime(),
    index metric_events_by_environment (environment, stored_at),
    index metric_events_by_unit (project, environment, name, unit, at) include (value)
);

create table usage (
    project nvarchar(201) collate Latin1_General_100_BIN2 not null references projects,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        index usage_by_environment,
    flag varbinary(200) not null,
    variant varbinary(100) not null,
    day date not null,
    count bigint not null,
    primary key nonclustered (project, environment, flag, day, variant),
    index usage_by_flag clustered (project, flag, day)
);

create table stored_events (
    project nvarchar(201) collate Latin1_General_100_BIN2 not null,
    day date not null,
    count bigint not null,
    primary key (project, day)
);

create table erasures (
    id bigint identity primary key,
    project nvarchar(201) collate Latin1_General_100_BIN2,
    experiment uniqueidentifier,
    environment nvarchar(100) collate Latin1_General_100_BIN2,
    at datetime2(6) not null default sysutcdatetime()
);

-- What `notify` does in PostgreSQL. Replicas ask how many there are, and for the last one.
create table signals (
    id bigint identity primary key,
    at datetime2(6) not null default sysutcdatetime()
);

-- Many rows can be deleted at once here, with a project, an environment or an organization.
-- A lock on the whole table would stop everybody else.
alter table exposures set (lock_escalation = disable);
alter table metric_events set (lock_escalation = disable);
alter table usage set (lock_escalation = disable);
alter table audit set (lock_escalation = disable);
alter table flags set (lock_escalation = disable);
alter table flag_configs set (lock_escalation = disable);
alter table segments set (lock_escalation = disable);
alter table experiments set (lock_escalation = disable);
alter table sdk_keys set (lock_escalation = disable);
alter table snapshots set (lock_escalation = disable);
alter table change_requests set (lock_escalation = disable);
alter table organization_roles set (lock_escalation = disable);
alter table organization_tokens set (lock_escalation = disable);
alter table invitations set (lock_escalation = disable);
alter table sessions set (lock_escalation = disable);
alter table stored_events set (lock_escalation = disable);
alter table erasures set (lock_escalation = disable);
go
-- What a person may do. Directory groups never apply to other accounts or organizations.
create view granted_roles as
    select u.id as person, b.organization, b.role, b.project, b.environment
    from users u join organization_roles b on b.user_id = u.id
    union all
    select u.id, b.organization, b.role, b.project, b.environment
    from users u
    cross apply (select distinct cast(value as varbinary(1400)) as name
                 from openjson(u.groups) where datalength(value) <= 1400) g
    join organization_roles b on b.organization = 'default' and b.group_name is not null
        and cast(b.group_name as varbinary(1400)) = g.name
    where u.provider in ('ldap', 'oidc');
go
-- Where a person is a member, see `organization_of` in PostgreSQL.
create view memberships as
    select distinct r.person, r.organization
    from granted_roles r join organizations o on o.[key] = r.organization
    where o.blocked = 0;
