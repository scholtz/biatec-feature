-- What people who use the service tell its operator. No references: it stays for its time
-- also when the organization or the account is deleted.
create table feedback (
    id binary(16) primary key,
    organization varchar(100) not null,
    person binary(16) not null,
    name mediumtext not null,
    page mediumtext not null,
    message mediumtext not null,
    status varchar(20) not null default 'new',
    created_at datetime(6) not null default current_timestamp(6),
    index feedback_by_person (person, created_at)
) collate utf8mb4_0900_bin;
