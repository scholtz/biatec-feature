-- What people who use the service tell its operator. No references: it stays for its time
-- also when the organization or the account is deleted.
create table feedback (
    id uniqueidentifier primary key,
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null,
    person uniqueidentifier not null,
    name nvarchar(max) collate Latin1_General_100_BIN2 not null,
    page nvarchar(max) collate Latin1_General_100_BIN2 not null,
    message nvarchar(max) collate Latin1_General_100_BIN2 not null,
    status nvarchar(20) collate Latin1_General_100_BIN2 not null default 'new',
    created_at datetime2(6) not null default sysutcdatetime(),
    index feedback_by_person (person, created_at)
);
