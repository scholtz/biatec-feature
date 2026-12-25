-- An attempt counts from its start, and is removed when it did not fail.
alter table login_failures add column id bigint generated always as identity primary key;
