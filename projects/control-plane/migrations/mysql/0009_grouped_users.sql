-- Whether the person has ever been in such a group. From then on the groups of the token do not
-- count, also when the provider deletes the user and creates it again.
alter table users add column grouped boolean not null default false;
