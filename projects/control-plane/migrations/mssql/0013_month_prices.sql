-- The prices of each month, as they were when it began: a month is billed with them.
create table month_prices (
    period nvarchar(7) collate Latin1_General_100_BIN2 primary key,
    document nvarchar(max) not null
);
