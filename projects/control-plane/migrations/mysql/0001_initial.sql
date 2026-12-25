-- The same tables as in PostgreSQL. What differs has a comment.
--
-- Every table has a primary key, because replication between servers of a group needs it.
-- `utf8mb4_0900_bin` compares every character, also the case and spaces at the end.
-- Keys have a length here, because an index has at most 3072 bytes.

create table organizations (
    `key` varchar(100) primary key,
    name mediumtext not null,
    approvals boolean not null default true,
    created_by binary(16),
    blocked boolean not null default false,
    created_at datetime(6) not null default current_timestamp(6)
) collate utf8mb4_0900_bin;
insert into organizations (`key`, name) values ('default', 'Default');

create table users (
    id binary(16) primary key default (uuid_to_bin(uuid())),
    provider varchar(20) not null check (provider in ('local', 'ldap', 'oidc', 'github')),
    external_id varchar(700) not null,
    username mediumtext not null,
    display_name mediumtext not null default (''),
    password_hash mediumtext,
    `groups` json not null default (json_array()),
    disabled boolean not null default false,
    created_at datetime(6) not null default current_timestamp(6),
    last_login_at datetime(6),
    last_organization varchar(100),
    unique (provider, external_id),
    foreign key (last_organization) references organizations (`key`) on delete set null
) collate utf8mb4_0900_bin;
alter table organizations
    add foreign key (created_by) references users (id) on delete set null;

create table environments (
    `key` varchar(100) primary key,
    name mediumtext not null,
    protected boolean not null default false,
    position integer not null default 0,
    created_at datetime(6) not null default current_timestamp(6)
) collate utf8mb4_0900_bin;

create table projects (
    -- An organization, a dot and a key.
    `key` varchar(201) primary key,
    name mediumtext not null,
    description mediumtext not null default (''),
    organization varchar(100) not null default 'default',
    created_at datetime(6) not null default current_timestamp(6),
    unique (organization, `key`),
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;

-- Documents of users are texts. The type `json` changes some numbers: 0.9092974268256817
-- comes back as 0.9092974268256816.
create table flags (
    project varchar(201) not null,
    `key` varchar(200) not null,
    type varchar(20) not null check (type in ('boolean', 'string', 'number', 'object')),
    kind varchar(20) not null check (kind in ('release', 'experiment', 'ops', 'permission')),
    description mediumtext not null default (''),
    owner mediumtext not null default (''),
    tags json not null default (json_array()),
    variants longtext not null check (json_valid(variants)),
    client_visible boolean not null default false,
    archived boolean not null default false,
    version bigint not null default 1,
    metadata longtext not null default ('{}') check (json_valid(metadata)),
    created_at datetime(6) not null default current_timestamp(6),
    updated_at datetime(6) not null default current_timestamp(6),
    primary key (project, `key`),
    foreign key (project) references projects (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table flag_configs (
    project varchar(201) not null,
    flag varchar(200) not null,
    environment varchar(100) not null,
    config longtext not null check (json_valid(config)),
    version bigint not null default 1,
    updated_at datetime(6) not null default current_timestamp(6),
    updated_by mediumtext not null,
    primary key (project, flag, environment),
    foreign key (project, flag) references flags (project, `key`) on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table segments (
    project varchar(201) not null,
    `key` varchar(100) not null,
    name mediumtext not null,
    description mediumtext not null default (''),
    rule longtext not null check (json_valid(rule)),
    version bigint not null default 1,
    updated_at datetime(6) not null default current_timestamp(6),
    primary key (project, `key`),
    foreign key (project) references projects (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table experiments (
    id binary(16) primary key default (uuid_to_bin(uuid())),
    project varchar(201) not null,
    `key` varchar(100) not null,
    name mediumtext not null,
    hypothesis mediumtext not null default (''),
    environment varchar(100) not null,
    flag varchar(200) not null,
    control_variant varchar(100) not null,
    metrics json not null,
    status varchar(20) not null default 'draft'
        check (status in ('draft', 'running', 'stopped')),
    allocation json,
    created_at datetime(6) not null default current_timestamp(6),
    started_at datetime(6),
    stopped_at datetime(6),
    -- An index has no condition here, but it ignores rows with an empty value.
    running boolean as (if(status = 'running', true, null)) virtual,
    unique (project, `key`),
    unique experiments_one_running (project, flag, environment, running),
    foreign key (project, flag) references flags (project, `key`) on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table sdk_keys (
    id binary(16) primary key,
    project varchar(201) not null,
    environment varchar(100) not null,
    kind varchar(20) not null check (kind in ('server', 'client')),
    name mediumtext not null,
    hash varbinary(32) not null unique,
    hint mediumtext not null,
    created_by mediumtext not null,
    created_at datetime(6) not null default current_timestamp(6),
    foreign key (project) references projects (`key`) on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table edge_keys (
    id binary(16) primary key,
    environment varchar(100) not null,
    name mediumtext not null,
    hash varbinary(32) not null unique,
    hint mediumtext not null,
    created_by mediumtext not null,
    created_at datetime(6) not null default current_timestamp(6),
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table snapshots (
    project varchar(201) not null,
    environment varchar(100) not null,
    revision bigint not null,
    schema_version integer not null,
    checksum varbinary(32) not null,
    content longblob not null,
    created_at datetime(6) not null default current_timestamp(6),
    primary key (project, environment, revision),
    foreign key (project) references projects (`key`) on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table sessions (
    hash varbinary(32) primary key,
    user_id binary(16) not null,
    expires_at datetime(6) not null,
    organization varchar(100),
    foreign key (user_id) references users (id) on delete cascade,
    foreign key (organization) references organizations (`key`) on delete set null
) collate utf8mb4_0900_bin;

create table login_failures (
    id bigint auto_increment primary key,
    username mediumtext not null,
    at datetime(6) not null default current_timestamp(6),
    index (username(200), at)
) collate utf8mb4_0900_bin;

create table oidc_flows (
    state_hash varbinary(32) primary key,
    verifier mediumtext not null,
    nonce mediumtext not null,
    expires_at datetime(6) not null
) collate utf8mb4_0900_bin;

create table organization_roles (
    id binary(16) primary key default (uuid_to_bin(uuid())),
    user_id binary(16),
    group_name varchar(700),
    role varchar(20) not null check (role in ('viewer', 'editor', 'approver', 'admin')),
    project varchar(201),
    environment varchar(100),
    organization varchar(100) not null default 'default',
    created_at datetime(6) not null default current_timestamp(6),
    -- A unique index would allow the same role twice when one of the values is empty.
    everything binary(32) as (unhex(sha2(json_array(
        organization, hex(user_id), group_name, role, project, environment), 256))) virtual,
    check ((user_id is null) <> (group_name is null)),
    unique (everything),
    foreign key (user_id) references users (id) on delete cascade,
    foreign key (organization) references organizations (`key`) on delete cascade,
    foreign key (organization, project) references projects (organization, `key`)
        on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table organization_tokens (
    id binary(16) primary key,
    name mediumtext not null,
    hash varbinary(32) not null unique,
    hint mediumtext not null,
    role varchar(20) not null check (role in ('viewer', 'editor', 'approver', 'admin')),
    project varchar(201),
    environment varchar(100),
    organization varchar(100) not null default 'default',
    created_by mediumtext not null,
    created_at datetime(6) not null default current_timestamp(6),
    expires_at datetime(6),
    foreign key (organization) references organizations (`key`) on delete cascade,
    foreign key (organization, project) references projects (organization, `key`)
        on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table invitations (
    id binary(16) primary key,
    organization varchar(100) not null,
    hash varbinary(32) not null unique,
    role varchar(20) not null check (role in ('viewer', 'editor', 'approver', 'admin')),
    project varchar(201),
    created_by mediumtext not null,
    creator varchar(100) not null,
    created_at datetime(6) not null default current_timestamp(6),
    expires_at datetime(6) not null default (current_timestamp(6) + interval 7 day),
    foreign key (organization) references organizations (`key`) on delete cascade,
    foreign key (organization, project) references projects (organization, `key`)
        on delete cascade
) collate utf8mb4_0900_bin;

create table change_requests (
    id binary(16) primary key default (uuid_to_bin(uuid())),
    project varchar(201) not null,
    title mediumtext not null,
    `change` longtext not null check (json_valid(`change`)),
    status varchar(20) not null default 'open'
        check (status in ('open', 'applied', 'rejected', 'cancelled')),
    author_id varchar(100) not null,
    author mediumtext not null,
    reviewer mediumtext,
    comment mediumtext not null default (''),
    created_at datetime(6) not null default current_timestamp(6),
    resolved_at datetime(6),
    foreign key (project) references projects (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table audit (
    id bigint auto_increment primary key,
    at datetime(6) not null default current_timestamp(6),
    actor mediumtext not null,
    action varchar(100) not null,
    project varchar(201),
    environment varchar(100),
    target mediumtext not null,
    `before` longtext check (json_valid(`before`)),
    after longtext check (json_valid(after)),
    organization varchar(100) not null default 'default',
    quota varchar(20),
    -- Large documents would have to be read to get their size.
    size bigint as (coalesce(length(`before`), 0) + coalesce(length(after), 0)) stored,
    index (project, id desc),
    index (organization, id desc),
    index (organization, quota, id desc)
) collate utf8mb4_0900_bin;

-- An organization whose history may be deleted. The row exists only inside of the
-- transaction that does it. A variable of the session would stay for the next one.
create table erasing (
    organization varchar(100) primary key
) collate utf8mb4_0900_bin;
create trigger audit_keeps_entries before delete on audit for each row
begin
    if not exists (select 1 from erasing where organization = old.organization) then
        signal sqlstate '45000' set message_text = 'the audit log is append-only';
    end if;
end;
create trigger audit_keeps_content before update on audit for each row
    signal sqlstate '45000' set message_text = 'the audit log is append-only';

create table edges (
    environment varchar(100) not null,
    instance_id varchar(200) not null,
    version mediumtext not null,
    revisions json not null,
    last_error mediumtext not null,
    seen_at datetime(6) not null default current_timestamp(6),
    primary key (environment, instance_id),
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table event_batches (
    id binary(16) primary key,
    at datetime(6) not null default current_timestamp(6),
    index (at)
) collate utf8mb4_0900_bin;

create table exposures (
    experiment binary(16) not null,
    unit varchar(700) not null,
    variant varchar(100) not null,
    multiple boolean not null default false,
    first_at datetime(6) not null,
    primary key (experiment, unit)
) collate utf8mb4_0900_bin;

create table metric_events (
    -- Without a key of our own, MySQL would look for rows to delete in all of them.
    id bigint auto_increment primary key,
    project varchar(201) not null,
    environment varchar(100) not null,
    name varchar(100) not null,
    unit varchar(700) not null,
    value double not null,
    at datetime(6) not null,
    stored_at datetime(6) not null default current_timestamp(6),
    index metric_events_by_unit (project, environment, name, unit(100), at),
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table `usage` (
    project varchar(201) not null,
    environment varchar(100) not null,
    flag varchar(200) not null,
    variant varchar(100) not null,
    day date not null,
    count bigint not null,
    primary key (project, environment, flag, day, variant),
    foreign key (project) references projects (`key`) on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade
) collate utf8mb4_0900_bin;

create table stored_events (
    project varchar(201) not null,
    day date not null,
    count bigint not null,
    primary key (project, day)
) collate utf8mb4_0900_bin;

create table erasures (
    id bigint auto_increment primary key,
    project varchar(201),
    experiment binary(16),
    at datetime(6) not null default current_timestamp(6)
) collate utf8mb4_0900_bin;

-- PostgreSQL can lock a row so that others may still refer to it. Here that lock would
-- stop the reports of edges while somebody changes a flag, so writers lock a row of
-- this table instead. The names of what is locked are spread over the numbers.
create table locks (
    kind tinyint unsigned,
    number tinyint unsigned,
    primary key (kind, number)
);
insert into locks (kind, number)
with recursive numbers (n) as (select 0 union all select n + 1 from numbers where n < 255)
select kind, n from numbers
cross join (select 0 as kind union all select 1 union all select 2 union all select 3) kinds;

-- What `notify` does in PostgreSQL. Replicas ask how many there are, and for the last one.
create table signals (
    id bigint auto_increment primary key,
    at datetime(6) not null default current_timestamp(6)
) collate utf8mb4_0900_bin;

-- Where a person is a member, see `organization_of` in PostgreSQL.
-- With the rights of whoever asks, so that the account that created it can be deleted.
create sql security invoker view memberships as
    select u.id as person, b.organization
    from users u join organization_roles b
        on b.user_id = u.id
        or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
            and b.group_name member of (u.`groups`))
    join organizations o on o.`key` = b.organization
    where not o.blocked;
