-- A change that could not be applied for a passing reason is tried again later, and does not
-- hold up the others. The previous version does not know these columns, and needs none.
alter table scheduled_changes add attempts int not null default 0, retry_at datetime2(6) null;
