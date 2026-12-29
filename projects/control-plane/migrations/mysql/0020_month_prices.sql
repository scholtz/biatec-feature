-- The prices of each month, as they were when it began: a month is billed with them.
create table month_prices (
    period varchar(7) primary key,
    document text not null
) collate utf8mb4_0900_bin;
