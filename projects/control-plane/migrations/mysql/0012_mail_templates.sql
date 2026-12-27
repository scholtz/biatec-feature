-- The texts of the messages that an organization has changed. Without a row, the text of the
-- program in the language counts.
create table mail_templates (
    organization varchar(100) not null,
    kind varchar(50) not null,
    language varchar(10) not null,
    subject varchar(500) not null,
    body mediumtext not null,
    updated_by mediumtext not null,
    updated_at datetime(6) not null default current_timestamp(6),
    primary key (organization, kind, language),
    foreign key (organization) references organizations (`key`) on delete cascade
) collate utf8mb4_0900_bin;
