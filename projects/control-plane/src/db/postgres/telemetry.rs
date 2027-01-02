use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{
    EdgeStatus, NewExposure, NewMetric, NewRequests, NewUsage, Report, Result, RunningExperiment,
    Telemetry,
};

/// One column of the rows that a statement gets as arrays.
fn column<'a, T, C>(rows: &'a [T], read: impl Fn(&'a T) -> C) -> Vec<C> {
    rows.iter().map(read).collect()
}

#[async_trait]
impl Telemetry for Postgres {
    async fn report(&self) -> Result<Box<dyn Report>> {
        Ok(self.session().await?)
    }

    async fn save_status(&self, status: &EdgeStatus) -> Result<()> {
        sqlx::query(
            "insert into edges (environment, instance_id, version, revisions, last_error)
             values ($1, $2, $3, $4, $5)
             on conflict (environment, instance_id) do update
             set version = excluded.version, revisions = excluded.revisions,
                 last_error = excluded.last_error, seen_at = now()",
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
        let added =
            sqlx::query("insert into event_batches (id) values ($1) on conflict do nothing")
                .bind(batch)
                .execute(&mut *self.0)
                .await?;
        Ok(added.rows_affected() == 1)
    }

    async fn projects_of_experiments(&mut self, experiments: &[Uuid]) -> Result<Vec<String>> {
        let query = "select distinct project from experiments where id = any($1)";
        Ok(sqlx::query_scalar(query).bind(experiments).fetch_all(&mut *self.0).await?)
    }

    async fn keep_projects(&mut self, projects: &[&str]) -> Result<BTreeMap<String, String>> {
        let rows = sqlx::query_as(
            "select key, organization from projects where key = any($1) order by key for key share",
        );
        let rows: Vec<(String, String)> = rows.bind(projects).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().collect())
    }

    async fn stored_today(&mut self, projects: &[&str]) -> Result<BTreeMap<String, i64>> {
        let rows = sqlx::query_as(
            "insert into stored_events as q (project, day, count)
             select key, current_date, 0 from unnest($1::text[]) as p (key) order by key
             on conflict (project, day) do update set count = q.count
             returning project, count",
        );
        let rows: Vec<(String, i64)> = rows.bind(projects).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().collect())
    }

    async fn count_stored(&mut self, added: &BTreeMap<String, i64>) -> Result<()> {
        sqlx::query(
            "update stored_events q set count = q.count + i.count
             from unnest($1::text[], $2::bigint[]) as i (project, count)
             where q.project = i.project and q.day = current_date",
        )
        .bind(added.keys().collect::<Vec<_>>())
        .bind(added.values().copied().collect::<Vec<_>>())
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
            "select id, project,
                 array(select jsonb_object_keys(allocation)) as variants,
                 array(select m ->> 'event' from jsonb_array_elements(metrics) m
                       where m ? 'event') as events
             from experiments where project = any($1) and environment = $2 and status in ('running', 'draft')",
        );
        Ok(rows.bind(projects).bind(environment).fetch_all(&mut *self.0).await?)
    }

    async fn exposed(&mut self, units: &[(Uuid, &str)]) -> Result<BTreeSet<(Uuid, String)>> {
        let rows = sqlx::query_as(
            "select x.experiment, x.unit
             from unnest($1::uuid[], $2::text[]) as i (experiment, unit)
             join exposures x on x.experiment = i.experiment and x.unit = i.unit",
        );
        let rows: Vec<(Uuid, String)> = rows
            .bind(column(units, |unit| unit.0))
            .bind(column(units, |unit| unit.1))
            .fetch_all(&mut *self.0)
            .await?;
        Ok(rows.into_iter().collect())
    }

    async fn add_exposures(&mut self, exposures: &[NewExposure]) -> Result<()> {
        sqlx::query(
            "insert into exposures as x (experiment, unit, variant, multiple, first_at, multiple_since)
             select i.experiment, i.unit, i.variant, i.multiple, to_timestamp(i.at / 1000.0),
                 case when i.multiple then now() end
             from unnest($1::uuid[], $2::text[], $3::text[], $4::boolean[], $5::bigint[])
                  as i (experiment, unit, variant, multiple, at)
             order by i.experiment, i.unit
             on conflict (experiment, unit) do update
             set multiple = x.multiple or excluded.multiple or x.variant <> excluded.variant,
                 first_at = least(x.first_at, excluded.first_at),
                 multiple_since = case when x.multiple then x.multiple_since
                     when excluded.multiple or x.variant <> excluded.variant then now() end",
        )
        .bind(column(exposures, |e| e.experiment))
        .bind(column(exposures, |e| e.unit.as_str()))
        .bind(column(exposures, |e| e.variant.as_str()))
        .bind(column(exposures, |e| e.multiple))
        .bind(column(exposures, |e| e.first_at))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn add_metrics(&mut self, environment: &str, metrics: &[NewMetric]) -> Result<()> {
        sqlx::query(
            "insert into metric_events (project, environment, name, unit, value, at, fields)
             select i.project, $6, i.name, i.unit, i.value, to_timestamp(i.at / 1000.0), i.fields
             from unnest($1::text[], $2::text[], $3::text[], $4::float8[], $5::bigint[], $7::text[])
                  as i (project, name, unit, value, at, fields)",
        )
        .bind(column(metrics, |m| m.project.as_str()))
        .bind(column(metrics, |m| m.name.as_str()))
        .bind(column(metrics, |m| m.unit.as_str()))
        .bind(column(metrics, |m| m.value))
        .bind(column(metrics, |m| m.at))
        .bind(environment)
        .bind(column(metrics, |m| m.fields.as_deref()))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn add_usage(&mut self, environment: &str, usage: &[NewUsage]) -> Result<()> {
        sqlx::query(
            "insert into usage as u (project, environment, flag, variant, day, count)
             select i.project, $5, i.flag, i.variant, current_date, i.count
             from unnest($1::text[], $2::text[], $3::text[], $4::bigint[])
                  as i (project, flag, variant, count)
             order by 1, 3, 4
             on conflict (project, environment, flag, day, variant)
             do update set count = u.count + excluded.count",
        )
        .bind(column(usage, |u| u.project.as_str()))
        .bind(column(usage, |u| u.flag.as_str()))
        .bind(column(usage, |u| u.variant.as_str()))
        .bind(column(usage, |u| u.count))
        .bind(environment)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn add_requests(&mut self, requests: &[NewRequests]) -> Result<()> {
        sqlx::query(
            "insert into api_requests as r (organization, project, day, count)
             select i.organization, i.project, (now() at time zone 'utc')::date, i.count
             from unnest($1::text[], $2::text[], $3::bigint[])
                  as i (organization, project, count)
             order by 1, 2
             on conflict (organization, project, day)
             do update set count = r.count + excluded.count",
        )
        .bind(column(requests, |r| r.organization.as_str()))
        .bind(column(requests, |r| r.project.as_str()))
        .bind(column(requests, |r| r.count))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}
