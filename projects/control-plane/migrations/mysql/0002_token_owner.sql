-- The person behind a token, as `user:` and the id. Null when nobody knows: the previous
-- version writes only the name for people to read.
alter table organization_tokens add column owner varchar(100);
update organization_tokens t set owner = (
    select concat('user:', min(bin_to_uuid(u.id))) from users u
    where concat(u.username, ' (', u.provider, ')') = t.created_by
    having count(*) = 1);
-- A proposal belongs to the person, whatever they made it with.
update change_requests r join organization_tokens t
    on r.author_id = concat('token:', bin_to_uuid(t.id))
    set r.author_id = t.owner
    where r.status = 'open' and t.owner is not null;
