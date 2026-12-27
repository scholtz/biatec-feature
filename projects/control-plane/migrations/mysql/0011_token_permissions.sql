-- The permissions of a token that has fewer than its role, as a JSON list. Null for all of
-- the role. A version without this column grants the role, which is why `role` holds the
-- largest role that has no permission beyond these.
-- One statement per file: MySQL cannot undo the first one when the second one fails.
alter table organization_tokens add column permissions longtext check (json_valid(permissions));
