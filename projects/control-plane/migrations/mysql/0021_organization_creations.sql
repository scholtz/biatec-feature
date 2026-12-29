-- How many organizations each person has created in a calendar month. It stays when the
-- organization is deleted, so that deleting does not give the free requests again.
create table organization_creations (
    user_id binary(16) not null,
    -- The first day of the month.
    month varchar(10) not null,
    created bigint not null,
    primary key (user_id, month),
    foreign key (user_id) references users (id) on delete cascade
) collate utf8mb4_0900_bin;
