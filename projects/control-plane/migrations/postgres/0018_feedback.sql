-- What people who use the service tell its operator. No references: it stays for its time
-- also when the organization or the account is deleted.
create table feedback (
    id uuid primary key,
    organization text not null,
    person uuid not null,
    name text not null,
    page text not null,
    message text not null,
    status text not null default 'new',
    created_at timestamptz not null default now()
);
create index feedback_by_person on feedback (person, created_at);
