-- The person behind a token, as `user:` and the id. Null when nobody knows: the previous
-- version writes only the name for people to read.
alter table organization_tokens add column owner text;
update organization_tokens t set owner = (
    select 'user:' || min(u.id::text) from users u
    where u.username || ' (' || u.provider || ')' = t.created_by
    having count(*) = 1);
-- A proposal belongs to the person, whatever they made it with.
update change_requests r set author_id = t.owner from organization_tokens t
    where r.status = 'open' and t.owner is not null and r.author_id = 'token:' || t.id::text;
