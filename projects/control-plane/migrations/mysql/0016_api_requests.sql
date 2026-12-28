-- API requests that the edges have answered, which are what the hosted service bills. No
-- references: the sums stay when the project or the organization is deleted.
create table api_requests (
    organization varchar(100) not null,
    project varchar(201) not null,
    day date not null,
    count bigint not null,
    primary key (organization, project, day),
    key api_requests_by_day (day)
) collate utf8mb4_0900_bin;
