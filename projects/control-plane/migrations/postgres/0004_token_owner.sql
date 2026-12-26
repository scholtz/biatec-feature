-- The person behind it, as `user:` and the id. Null when nobody knows: the previous version
-- does not write it, so this must stay possible.
alter table organization_tokens add column owner text;
alter table change_requests add column person text;
