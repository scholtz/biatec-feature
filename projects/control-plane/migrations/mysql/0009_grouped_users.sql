-- Whether they have ever been in such a group. From then on the groups of the token do not count.
alter table provisioned_users add column grouped boolean not null default false;
