-- A schedule can be paused. The previous version applies and cancels only what is 'waiting',
-- so a pause holds while it still runs.
declare @check sysname = (select name from sys.check_constraints
    where parent_object_id = object_id('scheduled_changes')
        and parent_column_id = columnproperty(object_id('scheduled_changes'), 'status', 'ColumnId'));
exec('alter table scheduled_changes drop constraint ' + @check);
alter table scheduled_changes add constraint scheduled_changes_status check (status in ('waiting', 'paused', 'applied', 'failed', 'cancelled'));
