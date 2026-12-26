-- The person behind a token, as `user:` and the id. Null when nobody knows: the previous
-- version writes only the name for people to read.
alter table organization_tokens add owner nvarchar(100) collate Latin1_General_100_BIN2;
go
update t set owner = (
    select 'user:' + min(lower(convert(nvarchar(36), u.id))) from users u
    where u.username + ' (' + u.provider + ')' = t.created_by
    having count(*) = 1)
from organization_tokens t;
-- A proposal belongs to the person, whatever they made it with.
update r set author_id = t.owner
from change_requests r join organization_tokens t
    on r.author_id = 'token:' + lower(convert(nvarchar(36), t.id))
where r.status = 'open' and t.owner is not null;
