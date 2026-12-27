-- The permissions of a token that has fewer than its role, as a JSON list. Null for all of
-- the role. A version without this column grants the role, which is why `role` holds the
-- largest role that has no permission beyond these.
alter table organization_tokens add permissions nvarchar(max) collate Latin1_General_100_BIN2
    check (permissions is null or isjson(permissions) = 1);
