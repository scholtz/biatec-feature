-- What the operator should look at. A condition is noted once for each subject and period.
-- No references: an alert stays when what it is about is deleted.
create table operator_alerts (
    id uuid primary key,
    kind text not null,
    subject text not null,
    period text not null,
    amount bigint not null,
    raised_at timestamptz not null default now(),
    acknowledged_at timestamptz,
    acknowledged_by text,
    unique (kind, subject, period)
);
