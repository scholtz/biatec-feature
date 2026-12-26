-- Accounts that the identity provider manages, over SCIM.
create table provisioned_users (
    -- What the identity provider knows it by. It can belong to another account later.
    id binary(16) primary key,
    person binary(16) not null unique,
    -- The name in lower case.
    `key` varchar(700) not null unique,
    -- As the identity provider sent them.
    attributes longtext not null check (json_valid(attributes)),
    created_at datetime(6) not null default current_timestamp(6),
    updated_at datetime(6) not null default current_timestamp(6),
    index (created_at, id),
    foreign key (person) references users (id) on delete cascade
) collate utf8mb4_0900_bin;
