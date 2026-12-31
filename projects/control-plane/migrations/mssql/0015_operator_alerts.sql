-- What the operator should look at. A condition is noted once for each subject and period.
-- No references: an alert stays when what it is about is deleted.
create table operator_alerts (
    id uniqueidentifier primary key,
    kind nvarchar(40) collate Latin1_General_100_BIN2 not null,
    subject nvarchar(400) collate Latin1_General_100_BIN2 not null,
    period nvarchar(10) collate Latin1_General_100_BIN2 not null,
    amount bigint not null,
    raised_at datetime2(6) not null default sysutcdatetime(),
    acknowledged_at datetime2(6),
    acknowledged_by nvarchar(max) collate Latin1_General_100_BIN2,
    unique (kind, subject, period)
);
