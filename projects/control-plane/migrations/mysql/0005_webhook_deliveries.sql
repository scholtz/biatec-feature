-- Without a foreign key: it would let every change wait for the webhook.
create table webhook_deliveries (
    id bigint auto_increment primary key,
    -- The id that receivers see. Unlike the number, it is never used again after a restore.
    message binary(16) not null,
    webhook binary(16) not null,
    event varchar(100) not null,
    data longtext not null check (json_valid(data)),
    created_at datetime(6) not null default current_timestamp(6),
    -- Null when nothing more is sent.
    next_at datetime(6) default current_timestamp(6),
    attempts integer not null default 0,
    sent_at datetime(6),
    delivered boolean not null default false,
    -- Answer to the last attempt, or why there was none.
    status integer,
    problem varchar(20),
    index (webhook, next_at, id),
    index (webhook, id desc),
    index (created_at)
) collate utf8mb4_0900_bin;
