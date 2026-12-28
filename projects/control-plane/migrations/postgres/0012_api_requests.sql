-- API requests that the edges have answered, which are what the hosted service bills. No
-- references: the sums stay when the project or the organization is deleted.
create table api_requests (
    organization text not null,
    project text not null,
    day date not null,
    count bigint not null,
    primary key (organization, project, day)
);
create index api_requests_by_day on api_requests (day);
