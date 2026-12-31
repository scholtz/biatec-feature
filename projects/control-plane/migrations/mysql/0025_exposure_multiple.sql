-- When a unit saw a second variant, so that its exposure is sent to data warehouses again.
alter table exposures add column multiple_since datetime(6);
-- Those from before this change may have been sent without it.
update exposures set multiple_since = now(6) where multiple;
