-- A schedule can be paused. The previous version applies and cancels only what is 'waiting',
-- so a pause holds while it still runs.
alter table scheduled_changes drop constraint scheduled_changes_status_check,
    add constraint scheduled_changes_status_check check (status in ('waiting', 'paused', 'applied', 'failed', 'cancelled'));
