use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, SqlServer, added, sql};
use crate::db::{
    EdgeStatus, Error, NewExposure, NewMetric, NewRequests, NewUsage, Report, Result,
    RunningExperiment, Telemetry, UnitOfWork,
};

/// Rows that a statement reads with `openjson`.
fn table<T>(rows: impl IntoIterator<Item = T>, row: impl Fn(T) -> Value) -> Json<Vec<Value>> {
    Json(rows.into_iter().map(row).collect())
}

/// Rows for one statement that keeps its locks. With some 5,000, SQL Server locks the whole
/// table instead, and everybody else waits.
pub(super) const ROWS: usize = 1_000;

/// What `openjson` reads into a column with bytes.
fn bytes(text: &str) -> String {
    BASE64_STANDARD.encode(text)
}

#[async_trait]
impl Telemetry for SqlServer {
    async fn report(&self) -> Result<Box<dyn Report>> {
        let mut session = self.session().await?;
        let today = sql("select convert(nchar(10), sysutcdatetime(), 23)");
        session.today = today.one(&mut session.db).await?;
        Ok(session)
    }

    async fn save_status(&self, status: &EdgeStatus) -> Result<()> {
        let mut session = self.session().await?;
        session.keep_environment(&status.environment).await?;
        for query in [
            "update edges set version = @P3, revisions = @P4, last_error = @P5,
                 seen_at = sysutcdatetime()
             where environment = @P1 and instance_id = @P2",
            "insert into edges (environment, instance_id, version, revisions, last_error)
             values (@P1, @P2, @P3, @P4, @P5)",
        ] {
            let query = sql(query).bind(&status.environment).bind(Text(&status.instance));
            let query = query.bind(Text(&status.version)).bind(Json(&status.revisions));
            let done = query.bind(Text(&status.last_error)).run(&mut session.db).await;
            // The same edge may just have added it on another connection.
            if !matches!(done, Err(Error::Unique(_))) && done? > 0 {
                break;
            }
        }
        session.commit().await
    }
}

// Reports about the same project wait for each other from `keep_projects` on. So the
// statements here lock their rows in any order, and nobody else adds a row that they have
// not found.

#[async_trait]
impl Report for Session {
    async fn is_new(&mut self, batch: Uuid) -> Result<bool> {
        let batch = sql("insert into event_batches (id) values (@P1)").bind(batch);
        added(batch.run(&mut self.db).await)
    }

    async fn projects_of_experiments(&mut self, experiments: &[Uuid]) -> Result<Vec<String>> {
        let rows = sql("select distinct project from experiments where id in (
                 select id from openjson(@P1) with (id uniqueidentifier '$'))");
        rows.bind(Json(experiments)).all(&mut self.db).await
    }

    async fn keep_projects(&mut self, projects: &[&str]) -> Result<BTreeMap<String, String>> {
        // No key ends with a space, see `Text`.
        let asked: Vec<&str> =
            projects.iter().copied().filter(|project| !project.ends_with(' ')).collect();
        let mut kept = BTreeMap::new();
        for chunk in asked.chunks(ROWS) {
            // In the order of the list, as this takes locks. A scan would keep every project.
            let rows = sql("select p.[key], p.organization
                 from openjson(@P1) with (project nvarchar(201) '$') n
                 inner loop join projects p with (forceseek, repeatableread, rowlock)
                     on p.[key] = n.project collate Latin1_General_100_BIN2");
            kept.extend(rows.bind(Json(chunk)).all::<(String, String)>(&mut self.db).await?);
        }
        let names: Vec<String> = kept.keys().map(|project| format!("events:{project}")).collect();
        self.lock_names(&names).await?;
        Ok(kept)
    }

    async fn stored_today(&mut self, projects: &[&str]) -> Result<BTreeMap<String, i64>> {
        if projects.is_empty() {
            return Ok(BTreeMap::new());
        }
        let missing = sql("insert into stored_events (project, day, count)
             select n.project, @P2, 0 from openjson(@P1) with (project nvarchar(201) '$') n
             where not exists (select 1 from stored_events
                 where project = n.project collate Latin1_General_100_BIN2 and day = @P2)");
        missing.bind(Json(projects)).bind(&self.today).run(&mut self.db).await?;
        let rows = sql("select s.project, s.count
             from openjson(@P1) with (project nvarchar(201) '$') n
             join stored_events s on s.project = n.project collate Latin1_General_100_BIN2
             where s.day = @P2");
        let rows = rows.bind(Json(projects)).bind(&self.today);
        Ok(rows.all::<(String, i64)>(&mut self.db).await?.into_iter().collect())
    }

    async fn count_stored(&mut self, added: &BTreeMap<String, i64>) -> Result<()> {
        let added: Vec<Value> = added
            .iter()
            .map(|(project, added)| json!({ "project": project, "added": added }))
            .collect();
        for chunk in added.chunks(ROWS) {
            let rows = sql("update s set count = s.count + n.added
                 from openjson(@P1) with (project nvarchar(201) '$.project',
                     added bigint '$.added') n
                 inner loop join stored_events s with (forceseek)
                     on s.project = n.project collate Latin1_General_100_BIN2 and s.day = @P2");
            rows.bind(Json(chunk)).bind(&self.today).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn running_experiments(
        &mut self,
        projects: &[&str],
        environment: &str,
    ) -> Result<Vec<RunningExperiment>> {
        type Row = (Uuid, String, Option<Json<BTreeMap<String, Value>>>, Json<Vec<Value>>);
        let rows = sql("select e.id, e.project, e.allocation, e.metrics
             from openjson(@P1) with (project nvarchar(201) '$') n
             join experiments e on e.project = n.project collate Latin1_General_100_BIN2
             where e.environment = @P2 and e.status in ('running', 'draft')");
        let rows = rows.bind(Json(projects)).bind(environment).all::<Row>(&mut self.db).await?;
        let experiment = |(id, project, allocation, metrics): Row| RunningExperiment {
            id,
            project,
            variants: allocation.map(|a| a.0.into_keys().collect()).unwrap_or_default(),
            events: metrics.0.iter().filter_map(|m| Some(m["event"].as_str()?.into())).collect(),
        };
        Ok(rows.into_iter().map(experiment).collect())
    }

    async fn exposed(&mut self, units: &[(Uuid, &str)]) -> Result<BTreeSet<(Uuid, String)>> {
        let rows = sql("select x.experiment, x.unit
             from openjson(@P1) with (
                 experiment uniqueidentifier '$.experiment', unit varbinary(700) '$.unit') n
             inner loop join exposures x on x.experiment = n.experiment and x.unit = n.unit");
        let units = table(
            units,
            |(experiment, unit)| json!({ "experiment": experiment, "unit": bytes(unit) }),
        );
        Ok(rows.bind(units).all(&mut self.db).await?.into_iter().collect())
    }

    async fn add_exposures(&mut self, exposures: &[NewExposure]) -> Result<()> {
        for query in [
            "update x set first_at = iif(n.first_at < x.first_at, n.first_at, x.first_at),
                 multiple = iif(x.multiple = 1 or n.multiple = 1 or x.variant <> n.variant, 1, 0),
                 multiple_since = iif(x.multiple = 1, x.multiple_since,
                     iif(n.multiple = 1 or x.variant <> n.variant, sysutcdatetime(), null))
             from (select experiment, unit, variant, multiple,
                       dateadd(millisecond, at % 86400000, dateadd(day, at / 86400000,
                           cast('1970-01-01' as datetime2(6)))) as first_at
                   from openjson(@P1) with (experiment uniqueidentifier '$.experiment',
                       unit varbinary(700) '$.unit', variant varbinary(100) '$.variant',
                       multiple bit '$.multiple', at bigint '$.at')) n
             inner loop join exposures x on x.experiment = n.experiment and x.unit = n.unit",
            "insert into exposures (experiment, unit, variant, multiple, first_at, multiple_since)
             select experiment, unit, variant, multiple,
                 dateadd(millisecond, at % 86400000, dateadd(day, at / 86400000,
                     cast('1970-01-01' as datetime2(6)))),
                 iif(multiple = 1, sysutcdatetime(), null)
             from openjson(@P1) with (experiment uniqueidentifier '$.experiment',
                 unit varbinary(700) '$.unit', variant varbinary(100) '$.variant',
                 multiple bit '$.multiple', at bigint '$.at') n
             where not exists (select 1 from exposures
                 where experiment = n.experiment and unit = n.unit)",
        ] {
            let exposures = table(exposures, |e| {
                json!({ "experiment": e.experiment, "unit": bytes(&e.unit),
                        "variant": bytes(&e.variant), "multiple": e.multiple, "at": e.first_at })
            });
            sql(query).bind(exposures).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn add_metrics(&mut self, environment: &str, metrics: &[NewMetric]) -> Result<()> {
        // Also keeps it: whoever deletes it erases only what is stored before.
        if !self.keep_environment(environment).await? {
            return Err(Error::ForeignKey(format!("no environment {environment}")));
        }
        let metrics = table(metrics, |m| {
            json!({ "project": m.project, "name": bytes(&m.name), "unit": bytes(&m.unit),
                    "value": format!("{:e}", m.value), "at": m.at,
                    "fields": m.fields.as_deref().map(bytes) })
        });
        let query =
            sql("insert into metric_events (project, environment, name, unit, value, at, fields)
             select project, @P1, name, unit, value,
                 dateadd(millisecond, at % 86400000, dateadd(day, at / 86400000,
                     cast('1970-01-01' as datetime2(6)))), fields
             from openjson(@P2) with (project nvarchar(201) '$.project',
                 name varbinary(100) '$.name', unit varbinary(700) '$.unit',
                 value float '$.value', at bigint '$.at', fields varbinary(2048) '$.fields')");
        query.bind(environment).bind(metrics).run(&mut self.db).await?;
        Ok(())
    }

    async fn add_usage(&mut self, environment: &str, usage: &[NewUsage]) -> Result<()> {
        if !self.keep_environment(environment).await? {
            return Err(Error::ForeignKey(format!("no environment {environment}")));
        }
        for query in [
            "update u set count = u.count + n.count
             from openjson(@P2) with (project nvarchar(201) '$.project',
                 flag varbinary(200) '$.flag', variant varbinary(100) '$.variant',
                 count bigint '$.count') n
             inner loop join usage u on u.project = n.project collate Latin1_General_100_BIN2
                 and u.environment = @P1 and u.flag = n.flag and u.day = @P3
                 and u.variant = n.variant",
            "insert into usage (project, environment, flag, variant, day, count)
             select project, @P1, flag, variant, @P3, count
             from openjson(@P2) with (project nvarchar(201) '$.project',
                 flag varbinary(200) '$.flag', variant varbinary(100) '$.variant',
                 count bigint '$.count') n
             where not exists (select 1 from usage
                 where project = n.project collate Latin1_General_100_BIN2
                     and environment = @P1 and flag = n.flag and day = @P3
                     and variant = n.variant)",
        ] {
            let usage = table(usage, |u| {
                json!({ "project": u.project, "flag": bytes(&u.flag),
                        "variant": bytes(&u.variant), "count": u.count })
            });
            sql(query).bind(environment).bind(usage).bind(&self.today).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn add_requests(&mut self, requests: &[NewRequests]) -> Result<()> {
        for query in [
            "update r set count = r.count + n.count
             from openjson(@P1) with (organization nvarchar(100) '$.organization',
                 project nvarchar(201) '$.project', count bigint '$.count') n
             inner loop join api_requests r
                 on r.organization = n.organization collate Latin1_General_100_BIN2
                 and r.project = n.project collate Latin1_General_100_BIN2 and r.day = @P2",
            "insert into api_requests (organization, project, day, count)
             select organization, project, @P2, count
             from openjson(@P1) with (organization nvarchar(100) '$.organization',
                 project nvarchar(201) '$.project', count bigint '$.count') n
             where not exists (select 1 from api_requests
                 where organization = n.organization collate Latin1_General_100_BIN2
                     and project = n.project collate Latin1_General_100_BIN2 and day = @P2)",
        ] {
            let requests = table(
                requests,
                |r| json!({ "organization": r.organization, "project": r.project, "count": r.count }),
            );
            sql(query).bind(requests).bind(&self.today).run(&mut self.db).await?;
        }
        Ok(())
    }
}
