-- The texts of the messages that an organization has changed. Without a row, the text of the
-- program in the language counts.
create table mail_templates (
    organization text not null references organizations on delete cascade,
    kind text not null,
    language text not null,
    subject text not null,
    body text not null,
    updated_by text not null,
    updated_at timestamptz not null default now(),
    primary key (organization, kind, language)
);
