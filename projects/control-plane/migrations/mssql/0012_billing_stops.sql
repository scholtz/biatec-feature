-- Organizations whose evaluations are refused, because they have used their free requests
-- and have no billing details.
create table billing_stops (
    organization nvarchar(100) collate Latin1_General_100_BIN2 primary key
        references organizations on delete cascade
);
