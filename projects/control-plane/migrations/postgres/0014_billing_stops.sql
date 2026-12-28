-- Organizations whose evaluations are refused, because they have used their free requests
-- and have no billing details.
create table billing_stops (
    organization text primary key references organizations on delete cascade,
    -- Unix time in seconds: the end of the month.
    until_at bigint not null
);
