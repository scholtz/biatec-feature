-- A flag file at an https address that an environment of a project follows. The token has to
-- be readable, as it is sent there.
create table git_sources (
    id uniqueidentifier primary key,
    project nvarchar(201) collate Latin1_General_100_BIN2 not null
        references projects on delete cascade,
    environment nvarchar(100) collate Latin1_General_100_BIN2 not null
        references environments on delete cascade,
    url nvarchar(2000) collate Latin1_General_100_BIN2 not null,
    -- Empty for a file that everybody may read.
    token nvarchar(max) collate Latin1_General_100_BIN2 not null,
    -- Who set it up. A sync applies only while they still have the right to.
    author_id nvarchar(100) collate Latin1_General_100_BIN2 not null,
    author nvarchar(max) collate Latin1_General_100_BIN2 not null,
    -- Of the file that was applied last, so that it is applied again only when it changes.
    content_hash nvarchar(64) collate Latin1_General_100_BIN2 not null default '',
    -- JSON array of the keys of the flags that this source manages.
    managed nvarchar(max) collate Latin1_General_100_BIN2 not null default '[]',
    -- JSON array of the flags that could not follow the file.
    flag_problems nvarchar(max) collate Latin1_General_100_BIN2 not null default '[]',
    problem nvarchar(40) collate Latin1_General_100_BIN2 not null default '',
    checked_at bigint not null default 0,
    applied_at bigint not null default 0,
    -- Unix time before which nobody reads it: the next look, or the end of a claim.
    lease_until bigint not null default 0,
    -- Names the one that is reading. A change of the settings removes it.
    holder nvarchar(36) collate Latin1_General_100_BIN2 not null default '',
    unique (project, environment),
    index git_sources_due (lease_until),
    index git_sources_by_environment (environment)
);
alter table git_sources set (lock_escalation = disable);
