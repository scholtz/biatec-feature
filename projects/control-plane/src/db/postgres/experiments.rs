use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::Session;
use crate::db::{
    ExperimentPlan, ExperimentRecord, ExperimentState, Experiments, ExposureRow, GuardWindow,
    NewGuard, Result, Results, VariantTotals,
};
use crate::model::{Metric, MetricKind, NewExperiment};

#[async_trait]
impl Experiments for Session {
    async fn insert_experiment(
        &mut self,
        id: Uuid,
        project: &str,
        experiment: &NewExperiment,
    ) -> Result<ExperimentRecord> {
        let row = sqlx::query_as(
            "insert into experiments (id, project, key, name, hypothesis, environment, flag,
                 control_variant, metrics)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             returning id, project, key, name, hypothesis, environment, flag, control_variant,
                 metrics, status, allocation, created_at, started_at, stopped_at",
        )
        .bind(id)
        .bind(project)
        .bind(&experiment.key)
        .bind(&experiment.name)
        .bind(&experiment.hypothesis)
        .bind(&experiment.environment)
        .bind(&experiment.flag)
        .bind(&experiment.control_variant)
        .bind(Json(&experiment.metrics));
        Ok(row.fetch_one(&mut *self.0).await?)
    }

    async fn experiment(&mut self, project: &str, key: &str) -> Result<Option<ExperimentState>> {
        let row = sqlx::query_as(
            "select id, environment, flag, control_variant, status from experiments
             where project = $1 and key = $2
                 and guard_series is null for update",
        );
        Ok(row.bind(project).bind(key).fetch_optional(&mut *self.0).await?)
    }

    async fn start_experiment(
        &mut self,
        id: Uuid,
        allocation: &BTreeMap<String, u32>,
    ) -> Result<()> {
        sqlx::query(
            "update experiments set status = 'running', started_at = now(), allocation = $2
             where id = $1",
        )
        .bind(id)
        .bind(Json(allocation))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn stop_experiment(&mut self, id: Uuid) -> Result<()> {
        sqlx::query("update experiments set status = 'stopped', stopped_at = now() where id = $1")
            .bind(id)
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    async fn delete_experiment(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from experiments where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn running_with(
        &mut self,
        project: &str,
        flag: &str,
        environment: Option<&str>,
    ) -> Result<Option<String>> {
        let row = sqlx::query_scalar(
            "select key from experiments where project = $1 and flag = $2
                 and ($3::text is null or environment = $3) and status = 'running' limit 1",
        );
        let row = row.bind(project).bind(flag).bind(environment);
        Ok(row.fetch_optional(&mut *self.0).await?)
    }

    async fn open_guard(&mut self, guard: &NewGuard<'_>) -> Result<()> {
        sqlx::query(
            "insert into experiments (id, project, key, name, environment, flag, control_variant,
                 metrics, allocation, started_at, guard_series)
             values ($1, $2, $3, $3, $4, $5, $6, $7, $8, now(), $9)",
        )
        .bind(guard.id)
        .bind(guard.project)
        .bind(guard.key())
        .bind(guard.environment)
        .bind(guard.flag)
        .bind(guard.from)
        .bind(Json(guard.metrics))
        .bind(Json(guard.allocation()))
        .bind(guard.series)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn guard(&mut self, series: Uuid) -> Result<Option<GuardWindow>> {
        type Row = (Uuid, String, String, String, Json<BTreeMap<String, u32>>);
        let row: Option<Row> = sqlx::query_as(
            "select id, environment, flag, control_variant, allocation from experiments
             where guard_series = $1",
        )
        .bind(series)
        .fetch_optional(&mut *self.0)
        .await?;
        Ok(row.map(|(id, environment, flag, from, allocation)| GuardWindow {
            id,
            environment,
            flag,
            from,
            allocation: allocation.0,
        }))
    }

    async fn close_guard(&mut self, series: Uuid) -> Result<bool> {
        let query = sqlx::query("delete from experiments where guard_series = $1");
        Ok(query.bind(series).execute(&mut *self.0).await?.rows_affected() > 0)
    }

    async fn guarding(
        &mut self,
        project: &str,
        environment: &str,
        flag: &str,
    ) -> Result<Option<Uuid>> {
        let query = sqlx::query_scalar(
            "select guard_series from experiments
             where project = $1 and environment = $2 and flag = $3
                 and guard_series is not null limit 1",
        );
        Ok(query.bind(project).bind(environment).bind(flag).fetch_optional(&mut *self.0).await?)
    }

    async fn guards(&mut self) -> Result<Vec<(String, Uuid)>> {
        let rows = sqlx::query_as(
            "select project, guard_series from experiments where guard_series is not null",
        );
        Ok(rows.fetch_all(&mut *self.0).await?)
    }
}

#[async_trait]
impl Results for Session {
    async fn limit_time(&mut self, time: Duration) -> Result<()> {
        sqlx::query("select set_config('statement_timeout', $1, true)")
            .bind(time.as_millis().to_string())
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    async fn plan(&mut self, project: &str, key: &str) -> Result<Option<ExperimentPlan>> {
        type Row = (Uuid, String, String, Json<Vec<Metric>>, Option<Json<BTreeMap<String, u32>>>);
        let row: Option<Row> = sqlx::query_as(
            "select id, environment, control_variant, metrics, allocation from experiments
             where project = $1 and key = $2
                 and guard_series is null",
        )
        .bind(project)
        .bind(key)
        .fetch_optional(&mut *self.0)
        .await?;
        Ok(row.map(|(id, environment, control_variant, metrics, allocation)| ExperimentPlan {
            id,
            environment,
            control_variant,
            metrics: metrics.0,
            allocation: allocation.map(|weights| weights.0).unwrap_or_default(),
        }))
    }

    async fn units(&mut self, experiment: Uuid) -> Result<BTreeMap<String, i64>> {
        let rows = sqlx::query_as(
            "select variant, count(*) from exposures
             where experiment = $1 and not multiple group by 1",
        );
        let rows: Vec<(String, i64)> = rows.bind(experiment).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().collect())
    }

    async fn exposures(
        &mut self,
        experiment: Uuid,
        after: &str,
        limit: i64,
    ) -> Result<Vec<ExposureRow>> {
        let rows = sqlx::query_as(
            "select unit, variant, multiple,
                 (extract(epoch from first_at) * 1000)::bigint as first_at
             from exposures where experiment = $1 and unit > $2 order by unit limit $3",
        );
        Ok(rows.bind(experiment).bind(after).bind(limit).fetch_all(&mut *self.0).await?)
    }

    async fn count_excluded(&mut self, experiment: Uuid) -> Result<i64> {
        let count =
            sqlx::query_scalar("select count(*) from exposures where experiment = $1 and multiple");
        Ok(count.bind(experiment).fetch_one(&mut *self.0).await?)
    }

    async fn totals(
        &mut self,
        project: &str,
        plan: &ExperimentPlan,
        event: &str,
        kind: MetricKind,
        max_value: f64,
        before_days: i64,
    ) -> Result<Vec<VariantTotals>> {
        let rows = sqlx::query_as(
            "select x.variant, count(*) as units, sum(t.value) as sum,
                 sum(t.value * t.value) as sum_of_squares,
                 sum(b.value) as sum_before, sum(b.value * b.value) as sum_of_squares_before,
                 sum(t.value * b.value) as sum_of_products,
                 count(*) filter (where b.value <> 0) as covered
             from exposures x cross join lateral (
                 select case when $5 then least(count(*), 1)::float8
                             else coalesce(sum(m.value) filter (
                                 where abs(m.value) between 1e-100 and $6), 0) end as value
                 from metric_events m
                 where m.project = $2 and m.environment = $3 and m.name = $4
                   and m.unit = x.unit and m.at >= x.first_at) t
             cross join lateral (
                 select case when $5 then least(count(*), 1)::float8
                             else coalesce(sum(m.value) filter (
                                 where abs(m.value) between 1e-100 and $6), 0) end as value
                 from metric_events m
                 where m.project = $2 and m.environment = $3 and m.name = $4
                   and m.unit = x.unit and m.at < x.first_at
                   and m.at >= x.first_at - make_interval(days => $7::int)) b
             where x.experiment = $1 and not x.multiple group by 1",
        )
        .bind(plan.id)
        .bind(project)
        .bind(&plan.environment)
        .bind(event)
        .bind(kind == MetricKind::Conversion)
        .bind(max_value)
        .bind(before_days);
        Ok(rows.fetch_all(&mut *self.0).await?)
    }

    async fn events_today(&mut self, project: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count::bigint from stored_events
             where project = $1 and day = (now() at time zone 'UTC')::date",
        );
        Ok(count.bind(project).fetch_optional(&mut *self.0).await?.unwrap_or(0))
    }
}
