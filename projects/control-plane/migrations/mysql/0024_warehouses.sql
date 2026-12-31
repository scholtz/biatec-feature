-- Data warehouses that an organization sends its data to. The secret has to be readable, as
-- it signs in there.
create table warehouses (
    id binary(16) primary key,
    organization varchar(100) not null,
    kind varchar(20) not null,
    settings mediumtext not null,
    secret mediumtext not null,
    -- The last day that was sent, such as 2027-01-31. Empty before the first.
    exported_through varchar(10) not null default '',
    problem varchar(400) not null default '',
    -- Unix time until which one replica is sending.
    lease_until bigint not null default 0,
    unique (organization, kind),
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;
