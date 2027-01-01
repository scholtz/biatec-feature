-- The export of a day reads by project and time.
create index metric_events_by_time on metric_events (project, at);
