-- The tables that Biatec Feature sends to. Replace `my_dataset` with the dataset that you
-- enter, and give the service account the right to read the metadata of these three tables and
-- to add rows to them (the role BigQuery Data Editor, on the dataset only).
--
-- BigQuery leaves out a batch that is sent a second time for about a minute only. When a day
-- fails and is sent again later, rows arrive twice. They have the same `row_id`: query the
-- views, which show the latest of each.

CREATE TABLE IF NOT EXISTS my_dataset.biatec_exposures (
    row_id STRING,
    sent_at TIMESTAMP,
    project STRING,
    environment STRING,
    experiment STRING,
    -- Another experiment can get the key of a deleted one, never its id.
    experiment_id STRING,
    flag STRING,
    unit STRING,
    variant STRING,
    -- Whether the unit had seen another variant when its row was sent. When that happens
    -- later, the row is sent again: the view shows the latest.
    multiple BOOL,
    `at` TIMESTAMP
) PARTITION BY DATE(`at`);

CREATE TABLE IF NOT EXISTS my_dataset.biatec_events (
    row_id STRING,
    sent_at TIMESTAMP,
    project STRING,
    environment STRING,
    name STRING,
    unit STRING,
    value FLOAT64,
    `at` TIMESTAMP,
    -- The custom fields of the event as a JSON object, NULL without any. They come from your
    -- applications and may hold personal data.
    fields STRING
) PARTITION BY DATE(`at`);

-- For a table that was created without it. Until then events arrive without their fields. Run
-- the statement of the view biatec_events_once again afterwards, so that it shows the column.
ALTER TABLE my_dataset.biatec_events ADD COLUMN IF NOT EXISTS fields STRING;

CREATE TABLE IF NOT EXISTS my_dataset.biatec_evaluations (
    row_id STRING,
    sent_at TIMESTAMP,
    project STRING,
    environment STRING,
    flag STRING,
    variant STRING,
    day DATE,
    count INT64
) PARTITION BY day;

CREATE OR REPLACE VIEW my_dataset.biatec_exposures_once AS
SELECT * FROM my_dataset.biatec_exposures
-- By the row alone: a late report can move the first exposure to an earlier day. A unit that
-- was ever seen with two variants stays so, also when it is seen anew after its row here
-- was removed with age.
WHERE TRUE QUALIFY ROW_NUMBER() OVER (PARTITION BY row_id ORDER BY multiple DESC, `at`, sent_at DESC) = 1;

CREATE OR REPLACE VIEW my_dataset.biatec_events_once AS
SELECT * FROM my_dataset.biatec_events
WHERE TRUE QUALIFY ROW_NUMBER() OVER (PARTITION BY DATE(`at`), row_id ORDER BY sent_at DESC) = 1;

CREATE OR REPLACE VIEW my_dataset.biatec_evaluations_once AS
SELECT * FROM my_dataset.biatec_evaluations
WHERE TRUE QUALIFY ROW_NUMBER() OVER (PARTITION BY day, row_id ORDER BY sent_at DESC) = 1;
