-- When a unit saw a second variant, so that its exposure is sent to data warehouses again.
alter table exposures add column multiple_since timestamptz;
