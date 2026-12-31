-- Data warehouses that an organization sends its data to. The secret has to be readable, as
-- it signs in there.
create table warehouses (
    id uuid primary key,
    organization text not null references organizations on delete cascade,
    kind text not null,
    settings text not null,
    secret text not null,
    -- The day that sending starts with, fixed when the warehouse is entered.
    first_day text not null,
    -- The last day that was sent, such as 2027-01-31. Empty before the first.
    exported_through text not null default '',
    problem text not null default '',
    -- Unix time until which one replica is sending.
    lease_until bigint not null default 0,
    -- Names the one that is sending. A change of the settings removes it.
    holder text not null default '',
    unique (organization, kind)
);
