-- A schedule can be paused. The previous version applies and cancels only what is 'waiting',
-- so a pause holds while it still runs.
alter table scheduled_changes drop check scheduled_changes_chk_2,
    add constraint scheduled_changes_status check (status in ('waiting', 'paused', 'applied', 'failed', 'cancelled'));
