create table provisioned_members (
    group_id binary(16) not null,
    user_id binary(16) not null,
    primary key (group_id, user_id),
    index (user_id),
    foreign key (group_id) references provisioned_groups (id) on delete cascade,
    foreign key (user_id) references provisioned_users (id) on delete cascade
) collate utf8mb4_0900_bin;
