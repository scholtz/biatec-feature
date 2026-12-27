-- The texts of the messages that an organization has changed. Without a row, the text of the
-- program in the language counts.
create table mail_templates (
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null
        references organizations on delete cascade,
    kind nvarchar(50) collate Latin1_General_100_BIN2 not null,
    language nvarchar(10) collate Latin1_General_100_BIN2 not null,
    subject nvarchar(500) collate Latin1_General_100_BIN2 not null,
    body nvarchar(max) collate Latin1_General_100_BIN2 not null,
    updated_by nvarchar(max) collate Latin1_General_100_BIN2 not null,
    updated_at datetime2(6) not null default sysutcdatetime(),
    primary key (organization, kind, language)
);
