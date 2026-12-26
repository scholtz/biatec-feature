-- Changes that wait for their time. A change request that has `apply_at` is put here when it is approved.
create table scheduled_changes (
    id uniqueidentifier primary key,
    project nvarchar(201) collate Latin1_General_100_BIN2 not null
        references projects on delete cascade,
    title nvarchar(max) collate Latin1_General_100_BIN2 not null,
    changes nvarchar(max) collate Latin1_General_100_BIN2 not null check (isjson(changes) = 1),
    due_at datetime2(6) not null,
    -- The steps of one rollout. When one fails, the rest does not run.
    series uniqueidentifier,
    -- A second person has approved it, so that it may change protected environments.
    approved bit not null,
    author_id nvarchar(100) collate Latin1_General_100_BIN2 not null,
    person nvarchar(100) collate Latin1_General_100_BIN2,
    author nvarchar(max) collate Latin1_General_100_BIN2 not null,
    status nvarchar(20) collate Latin1_General_100_BIN2 not null default 'waiting'
        check (status in ('waiting', 'applied', 'failed', 'cancelled')),
    -- Why it failed or was stopped, in English, as the audit log has it.
    outcome nvarchar(max) collate Latin1_General_100_BIN2,
    created_at datetime2(6) not null default sysutcdatetime(),
    resolved_at datetime2(6),
    index scheduled_changes_due (status, due_at),
    index scheduled_changes_by_project (project, due_at),
    index scheduled_changes_by_series (series)
);
alter table scheduled_changes set (lock_escalation = disable);
go
alter table change_requests add apply_at datetime2(6) null, series uniqueidentifier null;
