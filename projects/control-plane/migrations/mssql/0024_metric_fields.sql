-- The custom fields of a tracked event: the bytes of their JSON text, as the names are kept.
alter table metric_events add fields varbinary(2048);
