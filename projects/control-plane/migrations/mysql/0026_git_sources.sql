-- A flag file at an https address that an environment of a project follows. The token has to
-- be readable, as it is sent there.
create table git_sources (
    id binary(16) primary key,
    project varchar(201) not null,
    environment varchar(100) not null,
    url varchar(2000) not null,
    -- Empty for a file that everybody may read.
    token mediumtext not null,
    -- Who set it up. A sync applies only while they still have the right to.
    author_id varchar(100) not null,
    author mediumtext not null,
    -- Of the file that was applied last, so that it is applied again only when it changes.
    content_hash varchar(64) not null default '',
    -- JSON array of the keys of the flags that this source manages.
    managed mediumtext not null,
    -- JSON array of the flags that could not follow the file.
    flag_problems mediumtext not null,
    problem varchar(40) not null default '',
    checked_at bigint not null default 0,
    applied_at bigint not null default 0,
    -- Unix time before which nobody reads it: the next look, or the end of a claim.
    lease_until bigint not null default 0,
    -- Names the one that is reading. A change of the settings removes it.
    holder varchar(36) not null default '',
    unique (project, environment),
    foreign key (project) references projects (`key`) on delete cascade,
    foreign key (environment) references environments (`key`) on delete cascade,
    index git_sources_due (lease_until)
) collate utf8mb4_0900_bin;
