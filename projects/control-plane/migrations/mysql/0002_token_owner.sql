-- The person behind it, as `user:` and the id. Null when nobody knows: the previous version
-- does not write it, so this must stay possible.
-- One statement per file: MySQL cannot undo the first one when the second one fails.
alter table organization_tokens add column owner varchar(100);
