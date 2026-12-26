-- Accounts that the identity provider manages, over SCIM.
create table provisioned_users (
    -- What the identity provider knows it by. It can belong to another account later.
    id uniqueidentifier primary key,
    person uniqueidentifier not null unique references users on delete cascade,
    -- The name in lower case.
    [key] nvarchar(800) collate Latin1_General_100_BIN2 not null,
    -- As the identity provider sent them.
    attributes nvarchar(max) collate Latin1_General_100_BIN2 not null
        check (isjson(attributes) = 1),
    created_at datetime2(6) not null default sysutcdatetime(),
    updated_at datetime2(6) not null default sysutcdatetime(),
    unique nonclustered ([key]),
    index provisioned_users_by_time (created_at, id)
);
