-- When a unit saw a second variant, so that its exposure is sent to data warehouses again.
alter table exposures add multiple_since datetime2(6);
-- Those from before this change may have been sent without it.
go
update exposures set multiple_since = sysutcdatetime() where multiple = 1;
