-- Changes that wait for their time. A change request that has `apply_at` is put here when it is approved.
create table scheduled_changes (
    id binary(16) primary key,
    project varchar(201) not null,
    title mediumtext not null,
    changes longtext not null check (json_valid(changes)),
    due_at datetime(6) not null,
    -- The steps of one rollout. When one fails, the rest does not run.
    series binary(16),
    -- A second person has approved it, so that it may change protected environments.
    approved boolean not null,
    author_id varchar(100) not null,
    person varchar(100),
    author mediumtext not null,
    status varchar(20) not null default 'waiting'
        check (status in ('waiting', 'applied', 'failed', 'cancelled')),
    -- Why it failed or was stopped, in English, as the audit log has it.
    outcome mediumtext,
    created_at datetime(6) not null default current_timestamp(6),
    resolved_at datetime(6),
    foreign key (project) references projects (`key`) on delete cascade,
    index scheduled_changes_due (status, due_at),
    index scheduled_changes_by_project (project, due_at),
    index scheduled_changes_by_series (series)
) collate utf8mb4_0900_bin;
alter table change_requests add column apply_at datetime(6);
alter table change_requests add column series binary(16);
