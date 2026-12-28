-- Organizations whose evaluations are refused, because they have used their free requests
-- and have no billing details.
create table billing_stops (
    organization varchar(100) primary key,
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;
