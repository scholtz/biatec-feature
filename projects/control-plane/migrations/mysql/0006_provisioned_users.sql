-- Accounts that the identity provider manages, over SCIM.
create table provisioned_users (
    person binary(16) primary key,
    -- The name in lower case.
    `key` varchar(700) not null unique,
    -- As the identity provider sent them.
    attributes longtext not null check (json_valid(attributes)),
    created_at datetime(6) not null default current_timestamp(6),
    updated_at datetime(6) not null default current_timestamp(6),
    index (created_at, person),
    foreign key (person) references users (id) on delete cascade
) collate utf8mb4_0900_bin;
