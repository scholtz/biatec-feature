-- Addresses that hear about changes. The secret signs the messages, so it has to be readable.
create table webhooks (
    id binary(16) primary key,
    organization varchar(100) not null,
    name mediumtext not null,
    url mediumtext not null,
    secret varchar(100) not null,
    -- Empty for all.
    events longtext not null check (json_valid(events)),
    projects longtext not null check (json_valid(projects)),
    enabled boolean not null default true,
    created_by mediumtext not null,
    created_at datetime(6) not null default current_timestamp(6),
    -- Whoever sends a message has the lease. Nobody else sends one before `free_at`.
    lease binary(16),
    free_at datetime(6) not null default current_timestamp(6),
    -- Since the last success.
    failures integer not null default 0,
    failing_since datetime(6),
    index (enabled, free_at),
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;
