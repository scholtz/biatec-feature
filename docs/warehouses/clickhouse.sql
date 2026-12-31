-- The tables that Biatec Feature sends to. Create them in the database that you enter, and
-- give the user there only what it needs: SHOW TABLES and INSERT on these three.
-- The window lets ClickHouse leave out a batch that is sent a second time.

CREATE TABLE IF NOT EXISTS biatec_exposures (
    project String,
    environment String,
    experiment String,
    flag String,
    unit String,
    variant String,
    -- Whether the unit had seen another variant when its row was sent. That can happen
    -- later, and the row is not sent again.
    multiple Bool,
    at DateTime64(6, 'UTC')
) ENGINE = MergeTree ORDER BY (project, experiment, at)
SETTINGS non_replicated_deduplication_window = 10000;

CREATE TABLE IF NOT EXISTS biatec_events (
    project String,
    environment String,
    name String,
    unit String,
    value Float64,
    at DateTime64(6, 'UTC')
) ENGINE = MergeTree ORDER BY (project, name, at)
SETTINGS non_replicated_deduplication_window = 10000;

CREATE TABLE IF NOT EXISTS biatec_evaluations (
    project String,
    environment String,
    flag String,
    variant String,
    day Date,
    count UInt64
) ENGINE = MergeTree ORDER BY (project, flag, day)
SETTINGS non_replicated_deduplication_window = 10000;
