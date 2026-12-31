-- What the operator should look at. A condition is noted once for each subject and period.
-- No references: an alert stays when what it is about is deleted.
create table operator_alerts (
    id binary(16) primary key,
    kind varchar(40) not null,
    subject varchar(400) not null,
    period varchar(10) not null,
    amount bigint not null,
    raised_at datetime(6) not null default current_timestamp(6),
    acknowledged_at datetime(6),
    acknowledged_by mediumtext,
    unique (kind, subject, period)
) collate utf8mb4_0900_bin;
