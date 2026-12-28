-- Roles that an organization defines from the permissions of the program. A person or group
-- gets one like a built-in role: the role of the assignment is `c:` and the name. The check
-- below lets such names in.
create table custom_roles (
    organization text not null references organizations on delete cascade,
    name text not null,
    description text not null default '',
    -- A JSON list of permissions. A name that a version does not know gives nothing.
    permissions jsonb not null,
    updated_by text not null,
    updated_at timestamptz not null default now(),
    primary key (organization, name)
);

do $$
declare old_check text;
begin
    for old_check in
        select conname from pg_constraint
        where conrelid = 'organization_roles'::regclass and contype = 'c'
          and pg_get_constraintdef(oid) like '%viewer%'
    loop
        execute format('alter table organization_roles drop constraint %I', old_check);
    end loop;
end $$;
alter table organization_roles
    add check (role in ('viewer', 'editor', 'approver', 'admin') or role like 'c:%');
