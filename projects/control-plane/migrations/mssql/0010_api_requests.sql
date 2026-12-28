-- API requests that the edges have answered, which are what the hosted service bills. No
-- references: the sums stay when the project or the organization is deleted.
create table api_requests (
    organization nvarchar(100) collate Latin1_General_100_BIN2 not null,
    project nvarchar(201) collate Latin1_General_100_BIN2 not null,
    day date not null,
    count bigint not null,
    primary key (organization, project, day)
);
-- A large report must not lock the whole table.
alter table api_requests set (lock_escalation = disable);
create index api_requests_by_day on api_requests (day);
-- Batch ids are kept longer now that they protect bills, so the cleanup needs to find old ones.
create index event_batches_by_time on event_batches (at);
