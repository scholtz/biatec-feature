-- A flag file at an https address that an environment of a project follows. The token has to
-- be readable, as it is sent there.
create table git_sources (
    id uuid primary key,
    project text not null references projects on delete cascade,
    environment text not null references environments on delete cascade,
    url text not null,
    -- Empty for a file that everybody may read.
    token text not null,
    -- Who set it up. A sync applies only while they still have the right to.
    author_id text not null,
    author text not null,
    -- Of the file that was applied last, so that it is applied again only when it changes.
    content_hash text not null default '',
    -- JSON array of the keys of the flags that this source manages.
    managed text not null default '[]',
    -- JSON array of the flags that could not follow the file.
    flag_problems text not null default '[]',
    problem text not null default '',
    checked_at bigint not null default 0,
    applied_at bigint not null default 0,
    -- Unix time before which nobody reads it: the next look, or the end of a claim.
    lease_until bigint not null default 0,
    -- Names the one that is reading. A change of the settings removes it.
    holder text not null default '',
    unique (project, environment)
);
create index git_sources_due on git_sources (lease_until);
create index git_sources_by_environment on git_sources (environment);
