-- Changes that wait for their time. A change request that has `apply_at` is put here when it is approved.
create table scheduled_changes (
    id uuid primary key,
    project text not null references projects on delete cascade,
    title text not null,
    changes jsonb not null,
    due_at timestamptz not null,
    -- The steps of one rollout. When one fails, the rest does not run.
    series uuid,
    -- A second person has approved it, so that it may change protected environments.
    approved boolean not null,
    author_id text not null,
    person text,
    author text not null,
    status text not null default 'waiting'
        check (status in ('waiting', 'applied', 'failed', 'cancelled')),
    -- Why it failed or was stopped, in English, as the audit log has it.
    outcome text,
    created_at timestamptz not null default now(),
    resolved_at timestamptz
);
create index scheduled_changes_due on scheduled_changes (due_at) where status = 'waiting';
create index scheduled_changes_by_project on scheduled_changes (project, due_at);
alter table change_requests add column apply_at timestamptz;
alter table change_requests add column series uuid;
