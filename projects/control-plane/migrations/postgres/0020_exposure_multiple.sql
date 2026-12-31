-- When a unit saw a second variant, so that its exposure is sent to data warehouses again.
alter table exposures add column multiple_since timestamptz;
-- Those from before this change may have been sent without it.
update exposures set multiple_since = now() where multiple;
