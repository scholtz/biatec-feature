-- Roles that an organization defines from the permissions of the program. A person or group
-- gets one like a built-in role: the role of the assignment is `c:` and the name. The check
-- below lets such names in.
create table custom_roles (
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null
        references organizations on delete cascade,
    name nvarchar(18) collate Latin1_General_100_BIN2 not null,
    -- 300 characters, which can take two units each.
    description nvarchar(600) collate Latin1_General_100_BIN2 not null default '',
    -- A JSON list of permissions. A name that a version does not know gives nothing.
    permissions nvarchar(max) collate Latin1_General_100_BIN2 not null
        check (isjson(permissions) = 1),
    updated_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    updated_at datetime2(6) not null default sysutcdatetime(),
    primary key (organization, name)
);

declare @old sysname = (
    select name from sys.check_constraints
    where parent_object_id = object_id('organization_roles') and definition like '%viewer%');
if @old is not null
begin
    declare @drop nvarchar(max) = N'alter table organization_roles drop constraint ' + quotename(@old);
    exec (@drop);
end;
alter table organization_roles
    add check (role in ('viewer', 'editor', 'approver', 'admin') or role like 'c:%');
