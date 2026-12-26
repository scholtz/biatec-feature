-- Groups that the identity provider manages, over SCIM.
create table provisioned_groups (
    id binary(16) primary key,
    display_name mediumtext not null,
    -- The name in lower case, as roles are given to it.
    `key` varchar(700) not null unique,
    external_id varchar(700) unique,
    -- Roles can be given to this id as well, which is what the tokens of Entra ID contain.
    external_key varchar(700),
    created_at datetime(6) not null default current_timestamp(6),
    updated_at datetime(6) not null default current_timestamp(6),
    index (created_at, id)
) collate utf8mb4_0900_bin;
