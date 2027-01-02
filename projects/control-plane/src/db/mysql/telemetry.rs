use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;

use super::{MySql, Session, added};
use crate::db::{
    EdgeStatus, NewExposure, NewMetric, NewRequests, NewUsage, Report, Result, RunningExperiment,
    Telemetry,
};

/// Rows that a statement reads with `json_table`. A column of it ignores the case when it is
/// compared, unless it has the collation of the tables.
fn table<T>(rows: impl IntoIterator<Item = T>, row: impl Fn(T) -> Value) -> Json<Vec<Value>> {
    Json(rows.into_iter().map(row).collect())
}

#[async_trait]
impl Telemetry for MySql {
    async fn report(&self) -> Result<Box<dyn Report>> {
        let mut session = self.session().await?;
        // The date of a statement could change at midnight in the middle of a report.
        sqlx::query("set @today = current_date").execute(&mut *session.0).await?;
        Ok(session)
    }

    async fn save_status(&self, status: &EdgeStatus) -> Result<()> {
        sqlx::query(
            "insert into edges (environment, instance_id, version, revisions, last_error)
             values (?, ?, ?, ?, ?) as new on duplicate key update
                 version = new.version, revisions = new.revisions,
                 last_error = new.last_error, seen_at = now(6)",
        )
        .bind(&status.environment)
        .bind(&status.instance)
        .bind(&status.version)
        .bind(Json(&status.revisions))
        .bind(&status.last_error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl Report for Session {
    async fn is_new(&mut self, batch: Uuid) -> Result<bool> {
        let batch = sqlx::query("insert into event_batches (id) values (?)").bind(batch);
        added(batch.execute(&mut *self.0).await)
    }

    async fn projects_of_experiments(&mut self, experiments: &[Uuid]) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar(
            "select distinct project from experiments where id in (
                 select uuid_to_bin(x) from json_table(?, '$[*]' columns (x char(36) path '$')) i)",
        );
        Ok(rows.bind(Json(experiments)).fetch_all(&mut *self.0).await?)
    }

    async fn keep_projects(&mut self, projects: &[&str]) -> Result<BTreeMap<String, String>> {
        // Locks them in the order of the list. With another plan it could lock all projects.
        let rows = sqlx::query_as(
            "select p.`key`, p.organization from json_table(?, '$[*]' columns (
                 x varchar(201) character set utf8mb4 collate utf8mb4_0900_bin path '$')) i
             straight_join projects p force index (primary) on p.`key` = i.x for share of p",
        );
        let rows: Vec<(String, String)> = rows.bind(Json(projects)).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().collect())
    }

    async fn stored_today(&mut self, projects: &[&str]) -> Result<BTreeMap<String, i64>> {
        if projects.is_empty() {
            return Ok(BTreeMap::new());
        }
        // Also locks the rows that exist.
        sqlx::query(
            "insert into stored_events (project, day, count)
             select i.x, cast(@today as date), 0 from json_table(?, '$[*]' columns (
                 x varchar(201) character set utf8mb4 collate utf8mb4_0900_bin path '$')) i
             order by i.x on duplicate key update day = stored_events.day",
        )
        .bind(Json(projects))
        .execute(&mut *self.0)
        .await?;
        let rows = sqlx::query_as(
            "select s.project, s.count from json_table(?, '$[*]' columns (
                 x varchar(201) character set utf8mb4 collate utf8mb4_0900_bin path '$')) i
             straight_join stored_events s force index (primary)
                 on s.project = i.x and s.day = cast(@today as date)",
        );
        let rows: Vec<(String, i64)> = rows.bind(Json(projects)).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().collect())
    }

    async fn count_stored(&mut self, added: &BTreeMap<String, i64>) -> Result<()> {
        // An insert finds each row by its key: with a join, MySQL may read a small table from
        // start to end and lock the rows of all other projects. The rows exist already.
        sqlx::query(
            "insert into stored_events (project, day, count)
             select i.project, cast(@today as date), i.added from json_table(?, '$[*]' columns (
                 project varchar(201) character set utf8mb4 collate utf8mb4_0900_bin
                     path '$.project',
                 added bigint path '$.added')) i
             order by i.project on duplicate key update count = stored_events.count + i.added",
        )
        .bind(table(added, |(project, added)| json!({ "project": project, "added": added })))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn running_experiments(
        &mut self,
        projects: &[&str],
        environment: &str,
    ) -> Result<Vec<RunningExperiment>> {
        let rows = sqlx::query_as(
            "select e.id, e.project, coalesce(json_keys(e.allocation), json_array()) as variants,
                 coalesce(json_extract(e.metrics, '$[*].event'), json_array()) as events
             from json_table(?, '$[*]' columns (
                 x varchar(201) character set utf8mb4 collate utf8mb4_0900_bin path '$')) i
             straight_join experiments e on e.project = i.x
             where e.environment = ? and e.status in ('running', 'draft')",
        );
        Ok(rows.bind(Json(projects)).bind(environment).fetch_all(&mut *self.0).await?)
    }

    async fn exposed(&mut self, units: &[(Uuid, &str)]) -> Result<BTreeSet<(Uuid, String)>> {
        let rows = sqlx::query_as(
            "select x.experiment, x.unit from json_table(?, '$[*]' columns (
                 experiment char(36) path '$.experiment',
                 unit varchar(700) character set utf8mb4 collate utf8mb4_0900_bin
                     path '$.unit')) i
             straight_join exposures x
                 on x.experiment = uuid_to_bin(i.experiment) and x.unit = i.unit",
        );
        let units =
            table(units, |(experiment, unit)| json!({ "experiment": experiment, "unit": unit }));
        let rows: Vec<(Uuid, String)> = rows.bind(units).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().collect())
    }

    async fn add_exposures(&mut self, exposures: &[NewExposure]) -> Result<()> {
        let exposures = table(exposures, |e| {
            json!({ "experiment": e.experiment, "unit": e.unit, "variant": e.variant,
                    "multiple": e.multiple, "at": e.first_at })
        });
        sqlx::query(
            "insert into exposures (experiment, unit, variant, multiple, first_at, multiple_since)
             select new.experiment, new.unit, new.variant, new.multiple, new.first_at,
                 if(new.multiple, now(6), null) from (
                 select uuid_to_bin(i.experiment) as experiment, i.unit, i.variant, i.multiple,
                     timestampadd(microsecond, i.at * 1000, '1970-01-01') as first_at
                 from json_table(?, '$[*]' columns (
                     experiment char(36) path '$.experiment', unit varchar(700) path '$.unit',
                     variant varchar(100) character set utf8mb4 collate utf8mb4_0900_bin
                         path '$.variant',
                     multiple boolean path '$.multiple', at bigint path '$.at')) i
                 order by experiment, unit) new
             on duplicate key update
                 -- Before `multiple`, because the assignments see those before them.
                 multiple_since = if(exposures.multiple, exposures.multiple_since,
                     if(new.multiple or exposures.variant <> new.variant, now(6), null)),
                 multiple = exposures.multiple or new.multiple
                     or exposures.variant <> new.variant,
                 first_at = least(exposures.first_at, new.first_at)",
        )
        .bind(exposures)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn add_metrics(&mut self, environment: &str, metrics: &[NewMetric]) -> Result<()> {
        let metrics = table(metrics, |m| {
            // As text, because the JSON of MySQL rounds some numbers.
            json!({ "project": m.project, "name": m.name, "unit": m.unit,
                    "value": m.value.to_string(), "at": m.at, "fields": m.fields })
        });
        sqlx::query(
            "insert into metric_events (project, environment, name, unit, value, at, fields)
             select i.project, ?, i.name, i.unit, i.value,
                 timestampadd(microsecond, i.at * 1000, '1970-01-01'), i.fields
             from json_table(?, '$[*]' columns (
                 project varchar(201) path '$.project', name varchar(100) path '$.name',
                 unit varchar(700) path '$.unit', value double path '$.value',
                 at bigint path '$.at', fields text path '$.fields')) i",
        )
        .bind(environment)
        .bind(metrics)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn add_usage(&mut self, environment: &str, usage: &[NewUsage]) -> Result<()> {
        let usage = table(usage, |u| {
            json!({ "project": u.project, "flag": u.flag, "variant": u.variant,
                    "count": u.count })
        });
        sqlx::query(
            "insert into `usage` (project, environment, flag, variant, day, count)
             select * from (
                 select i.project, ? as environment, i.flag, i.variant,
                     cast(@today as date) as day, i.count
                 from json_table(?, '$[*]' columns (
                     project varchar(201) path '$.project', flag varchar(200) path '$.flag',
                     variant varchar(100) path '$.variant', count bigint path '$.count')) i
                 order by i.project, i.flag, i.variant) new
             on duplicate key update count = `usage`.count + new.count",
        )
        .bind(environment)
        .bind(usage)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn add_requests(&mut self, requests: &[NewRequests]) -> Result<()> {
        let requests = table(
            requests,
            |r| json!({ "organization": r.organization, "project": r.project, "count": r.count }),
        );
        sqlx::query(
            "insert into api_requests (organization, project, day, count)
             select * from (
                 select i.organization, i.project, utc_date() as day, i.count
                 from json_table(?, '$[*]' columns (
                     organization varchar(100) path '$.organization',
                     project varchar(201) path '$.project', count bigint path '$.count')) i
                 order by i.organization, i.project) new
             on duplicate key update count = api_requests.count + new.count",
        )
        .bind(requests)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}
