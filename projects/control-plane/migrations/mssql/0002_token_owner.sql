-- The person behind it, as `user:` and the id. Null when nobody knows: the previous version
-- does not write it, so this must stay possible.
alter table organization_tokens add owner nvarchar(100) collate Latin1_General_100_BIN2;
alter table change_requests add person nvarchar(100) collate Latin1_General_100_BIN2;
