-- The prices of each month, as they were when it began: a month is billed with them.
create table month_prices (
    period text primary key,
    document text not null
);
