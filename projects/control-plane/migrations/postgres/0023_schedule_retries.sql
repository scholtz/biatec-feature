-- A change that could not be applied for a passing reason is tried again later, and does not
-- hold up the others. The previous version does not know these columns, and needs none.
alter table scheduled_changes add column attempts int not null default 0;
alter table scheduled_changes add column retry_at timestamptz;
-- For the order of the steps of a rollout, which the scheduler asks about for each one.
create index scheduled_changes_waiting_series on scheduled_changes (series, due_at)
    where status = 'waiting';
