-- The custom fields of a tracked event, as JSON text, which is kept as it was sent.
alter table metric_events add column fields text;
