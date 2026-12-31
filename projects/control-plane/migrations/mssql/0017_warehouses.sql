-- Data warehouses that an organization sends its data to. The secret has to be readable, as
-- it signs in there.
create table warehouses (
    id uniqueidentifier primary key,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null
        references organizations on delete cascade,
    kind nvarchar(20) collate Latin1_General_100_BIN2 not null,
    settings nvarchar(max) collate Latin1_General_100_BIN2 not null,
    secret nvarchar(max) collate Latin1_General_100_BIN2 not null,
    -- The day that sending starts with, fixed when the warehouse is entered.
    first_day nvarchar(10) collate Latin1_General_100_BIN2 not null,
    -- The last day that was sent, such as 2027-01-31. Empty before the first.
    exported_through nvarchar(10) collate Latin1_General_100_BIN2 not null default '',
    problem nvarchar(400) collate Latin1_General_100_BIN2 not null default '',
    -- Unix time until which one replica is sending.
    lease_until bigint not null default 0,
    -- Names the one that is sending. A change of the settings removes it.
    holder nvarchar(36) collate Latin1_General_100_BIN2 not null default '',
    unique (organization, kind)
);
