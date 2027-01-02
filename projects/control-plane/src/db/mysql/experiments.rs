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
        sqlx::query(
            "insert into experiments (id, project, `key`, name, hypothesis, environment, flag,
                 control_variant, metrics)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(project)
        .bind(&experiment.key)
        .bind(&experiment.name)
        .bind(&experiment.hypothesis)
        .bind(&experiment.environment)
        .bind(&experiment.flag)
        .bind(&experiment.control_variant)
        .bind(Json(&experiment.metrics))
        .execute(&mut *self.0)
        .await?;
        let row = sqlx::query_as(
            "select id, project, `key`, name, hypothesis, environment, flag, control_variant,
                 metrics, status, allocation, created_at, started_at, stopped_at
             from experiments where id = ?",
        );
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn experiment(&mut self, project: &str, key: &str) -> Result<Option<ExperimentState>> {
        let row = sqlx::query_as(
            "select id, environment, flag, control_variant, status from experiments
             where project = ? and `key` = ?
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
            "update experiments set status = 'running', started_at = now(6), allocation = ?
             where id = ?",
        )
        .bind(Json(allocation))
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn stop_experiment(&mut self, id: Uuid) -> Result<()> {
        sqlx::query("update experiments set status = 'stopped', stopped_at = now(6) where id = ?")
            .bind(id)
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    async fn delete_experiment(&mut self, id: Uuid) -> Result<()> {
        for query in
            ["insert into erasures (experiment) values (?)", "delete from experiments where id = ?"]
        {
            sqlx::query(query).bind(id).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn running_with(
        &mut self,
        project: &str,
        flag: &str,
        environment: Option<&str>,
    ) -> Result<Option<String>> {
        let row = sqlx::query_scalar(
            "select `key` from experiments where project = ? and flag = ?
                 and (? is null or environment = ?) and status = 'running' limit 1",
        );
        let row = row.bind(project).bind(flag).bind(environment).bind(environment);
        Ok(row.fetch_optional(&mut *self.0).await?)
    }

    async fn open_guard(&mut self, guard: &NewGuard<'_>) -> Result<()> {
        sqlx::query(
            "insert into experiments (id, project, `key`, name, environment, flag,
                 control_variant, metrics, allocation, started_at, guard_series)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, now(6), ?)",
        )
        .bind(guard.id)
        .bind(guard.project)
        .bind(guard.key())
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
             where guard_series = ?",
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
        // The exposures are removed later, as those of a deleted experiment.
        sqlx::query(
            "insert into erasures (experiment)
             select id from experiments where guard_series = ?",
        )
        .bind(series)
        .execute(&mut *self.0)
        .await?;
        let query = sqlx::query("delete from experiments where guard_series = ?");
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
             where project = ? and environment = ? and flag = ?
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
        // The first one does not count for statements that wait for a lock. The pool
        // removes both after the transaction.
        for (query, limit) in [
            ("set session max_execution_time = ?", time.as_millis()),
            ("set session innodb_lock_wait_timeout = ?", time.as_millis().div_ceil(1_000)),
        ] {
            let limit = u64::try_from(limit).unwrap_or(u64::MAX);
            sqlx::query(query).bind(limit).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn plan(&mut self, project: &str, key: &str) -> Result<Option<ExperimentPlan>> {
        type Row = (Uuid, String, String, Json<Vec<Metric>>, Option<Json<BTreeMap<String, u32>>>);
        let row: Option<Row> = sqlx::query_as(
            "select id, environment, control_variant, metrics, allocation from experiments
             where project = ? and `key` = ?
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
             where experiment = ? and not multiple group by 1",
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
                 cast(timestampdiff(microsecond, '1970-01-01', first_at) div 1000 as signed)
                     as first_at
             from exposures where experiment = ? and unit > ? order by unit limit ?",
        );
        Ok(rows.bind(experiment).bind(after).bind(limit).fetch_all(&mut *self.0).await?)
    }

    async fn count_excluded(&mut self, experiment: Uuid) -> Result<i64> {
        let count =
            sqlx::query_scalar("select count(*) from exposures where experiment = ? and multiple");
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
        // Without the index, MySQL reads all events for each unit as long as its statistics
        // are older than the events.
        let rows = sqlx::query_as(
            "select x.variant, count(*) as units, sum(t.value) as sum,
                 sum(t.value * t.value) as sum_of_squares,
                 sum(b.value) as sum_before, sum(b.value * b.value) as sum_of_squares_before,
                 sum(t.value * b.value) as sum_of_products,
                 cast(coalesce(sum(b.value <> 0), 0) as signed) as covered
             from exposures x cross join lateral (
                 select cast(if(?, least(count(*), 1), coalesce(sum(
                            if(abs(m.value) between 1e-100 and ?, m.value, null)), 0))
                        as double) as value
                 from metric_events m force index (metric_events_by_unit)
                 where m.project = ? and m.environment = ? and m.name = ?
                   and m.unit = x.unit and m.at >= x.first_at) t
             cross join lateral (
                 select cast(if(?, least(count(*), 1), coalesce(sum(
                            if(abs(m.value) between 1e-100 and ?, m.value, null)), 0))
                        as double) as value
                 from metric_events m force index (metric_events_by_unit)
                 where m.project = ? and m.environment = ? and m.name = ?
                   and m.unit = x.unit and m.at < x.first_at
                   and m.at >= timestampadd(day, -?, x.first_at)) b
             where x.experiment = ? and not x.multiple group by 1",
        )
        .bind(kind == MetricKind::Conversion)
        .bind(max_value)
        .bind(project)
        .bind(&plan.environment)
        .bind(event)
        .bind(kind == MetricKind::Conversion)
        .bind(max_value)
        .bind(project)
        .bind(&plan.environment)
        .bind(event)
        .bind(before_days)
        .bind(plan.id);
        Ok(rows.fetch_all(&mut *self.0).await?)
    }

    async fn events_today(&mut self, project: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select cast(count as signed) from stored_events
             where project = ? and day = cast(utc_timestamp() as date)",
        );
        Ok(count.bind(project).fetch_optional(&mut *self.0).await?.unwrap_or(0))
    }
}
