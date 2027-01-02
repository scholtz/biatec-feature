-- The tables that Biatec Feature sends to. Create them in the database that you enter, and
-- give the user there only what it needs: SHOW TABLES and INSERT on these three.
-- The window lets ClickHouse leave out a batch that is sent a second time.

CREATE TABLE IF NOT EXISTS biatec_exposures (
    project String,
    environment String,
    experiment String,
    -- Another experiment can get the key of a deleted one, never its id.
    experiment_id String,
    flag String,
    unit String,
    variant String,
    -- Whether the unit had seen another variant when its row was sent. When that happens
    -- later, a second row is sent: query the view biatec_exposures_once.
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
    at DateTime64(6, 'UTC'),
    -- The custom fields of the event as a JSON object, empty without any. They come from your
    -- applications and may hold personal data.
    fields String
) ENGINE = MergeTree ORDER BY (project, name, at)
SETTINGS non_replicated_deduplication_window = 10000;

-- For a table that was created without it. Until then events arrive without their fields.
ALTER TABLE biatec_events ADD COLUMN IF NOT EXISTS fields String;

CREATE TABLE IF NOT EXISTS biatec_evaluations (
    project String,
    environment String,
    flag String,
    variant String,
    day Date,
    count UInt64
) ENGINE = MergeTree ORDER BY (project, flag, day)
SETTINGS non_replicated_deduplication_window = 10000;

-- One row for each unit of an experiment.
CREATE VIEW IF NOT EXISTS biatec_exposures_once AS
SELECT t.project AS project, t.environment AS environment, t.experiment AS experiment,
    t.experiment_id AS experiment_id, t.flag AS flag, t.unit AS unit, argMin(t.variant, t.at) AS variant,
    max(t.multiple) AS multiple, min(t.at) AS at
FROM biatec_exposures AS t
GROUP BY t.project, t.environment, t.experiment, t.experiment_id, t.flag, t.unit;
