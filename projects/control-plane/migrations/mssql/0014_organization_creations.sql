-- How many organizations each person has created in a calendar month. It stays when the
-- organization is deleted, so that deleting does not give the free requests again.
create table organization_creations (
    user_id uniqueidentifier not null references users on delete cascade,
    -- The first day of the month.
    month varchar(10) not null,
    created bigint not null,
    primary key (user_id, month)
);
