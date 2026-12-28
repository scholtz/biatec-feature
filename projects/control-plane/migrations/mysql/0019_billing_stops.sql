-- Organizations whose evaluations are refused, because they have used their free requests
-- and have no billing details.
create table billing_stops (
    organization varchar(100) primary key,
    -- Unix time in seconds: the end of the month.
    until_at bigint not null,
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;
