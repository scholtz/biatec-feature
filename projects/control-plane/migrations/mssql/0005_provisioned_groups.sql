-- Groups that the identity provider manages, over SCIM.
create table provisioned_groups (
    id uniqueidentifier primary key,
    display_name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    -- The name in lower case, as roles are given to it.
    [key] nvarchar(800) collate Latin1_General_100_BIN2 not null,
    external_id nvarchar(800) collate Latin1_General_100_BIN2,
    -- Roles can be given to this id as well, which is what the tokens of Entra ID contain.
    external_key nvarchar(800) collate Latin1_General_100_BIN2,
    created_at datetime2(6) not null default sysutcdatetime(),
    updated_at datetime2(6) not null default sysutcdatetime(),
    unique nonclustered ([key]),
    index provisioned_groups_by_time (created_at, id)
);
create unique index provisioned_groups_by_external_id on provisioned_groups (external_id)
    where external_id is not null;
create table provisioned_members (
    group_id uniqueidentifier not null references provisioned_groups on delete cascade,
    user_id uniqueidentifier not null references provisioned_users on delete cascade,
    primary key (group_id, user_id),
    index provisioned_members_by_user (user_id)
);
alter table provisioned_members set (lock_escalation = disable);
-- Whether the person has ever been in one. From then on the groups of the token do not count,
-- also when the provider deletes the user and creates it again.
alter table users add grouped bit not null default 0;
