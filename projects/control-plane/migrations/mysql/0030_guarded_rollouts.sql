-- A rollout that watches metrics measures each step like an experiment. Such a row has the series
-- of its rollout and stays a draft, so that a replica of the previous version does not use it.
alter table experiments add column guard_series binary(16);
create index experiments_by_guard on experiments (guard_series);
