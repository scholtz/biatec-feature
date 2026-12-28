-- Roles that an organization defines from the permissions of the program. A person or group
-- gets one like a built-in role: the role of the assignment is `c:` and the name.
-- One statement per file: MySQL cannot undo the first one when the second one fails.
create table custom_roles (
    organization varchar(100) not null,
    name varchar(18) not null,
    description varchar(300) not null default '',
    -- A JSON list of permissions. A name that a version does not know gives nothing.
    permissions longtext not null check (json_valid(permissions)),
    updated_by mediumtext not null,
    updated_at datetime(6) not null default current_timestamp(6),
    primary key (organization, name),
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;
