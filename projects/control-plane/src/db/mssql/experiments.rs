use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, sql};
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
        self.keep_environment(&experiment.environment).await?;
        sql("insert into experiments (id, project, [key], name, hypothesis, environment, flag,
                 control_variant, metrics)
             output inserted.*
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9)")
        .bind(id)
        .bind(project)
        .bind(&experiment.key)
        .bind(Text(&experiment.name))
        .bind(Text(&experiment.hypothesis))
        .bind(&experiment.environment)
        .bind(&experiment.flag)
        .bind(Text(&experiment.control_variant))
        .bind(Json(&experiment.metrics))
        .one(&mut self.db)
        .await
    }

    async fn experiment(&mut self, project: &str, key: &str) -> Result<Option<ExperimentState>> {
        let row = sql("select id, environment, flag, control_variant, status
             from experiments with (updlock, rowlock) where project = @P1 and [key] = @P2
                 and guard_series is null");
        row.bind(project).bind(key).optional(&mut self.db).await
    }

    async fn start_experiment(
        &mut self,
        id: Uuid,
        allocation: &BTreeMap<String, u32>,
    ) -> Result<()> {
        let query = sql("update experiments set status = 'running',
                 started_at = sysutcdatetime(), allocation = @P2
             where id = @P1");
        query.bind(id).bind(Json(allocation)).run(&mut self.db).await?;
        Ok(())
    }

    async fn stop_experiment(&mut self, id: Uuid) -> Result<()> {
        let query = sql("update experiments set status = 'stopped', stopped_at = sysutcdatetime()
             where id = @P1");
        query.bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn delete_experiment(&mut self, id: Uuid) -> Result<()> {
        for query in [
            "insert into erasures (experiment) values (@P1)",
            "delete from experiments where id = @P1",
        ] {
            sql(query).bind(id).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn running_with(
        &mut self,
        project: &str,
        flag: &str,
        environment: Option<&str>,
    ) -> Result<Option<String>> {
        let row = sql("select top (1) [key] from experiments where project = @P1 and flag = @P2
                 and (@P3 is null or environment = @P3) and status = 'running'");
        row.bind(project).bind(flag).bind(environment).optional(&mut self.db).await
    }

    async fn open_guard(&mut self, guard: &NewGuard<'_>) -> Result<()> {
        sql(
            "insert into experiments (id, project, [key], name, environment, flag, control_variant,
                 metrics, allocation, started_at, guard_series)
             values (@P1, @P2, @P3, @P3, @P4, @P5, @P6, @P7, @P8, sysutcdatetime(), @P9)",
        )
        .bind(guard.id)
        .bind(guard.project)
        .bind(guard.key().as_str())
        .bind(guard.environment)
        .bind(guard.flag)
        .bind(guard.from)
        .bind(Json(guard.metrics))
        .bind(Json(guard.allocation()))
        .bind(guard.series)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn guard(&mut self, series: Uuid) -> Result<Option<GuardWindow>> {
        type Row = (Uuid, String, String, String, Json<BTreeMap<String, u32>>);
        let row = sql("select id, environment, flag, control_variant, allocation from experiments
             where guard_series = @P1");
        let row: Option<Row> = row.bind(series).optional(&mut self.db).await?;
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
        sql("insert into erasures (experiment)
             select id from experiments where guard_series = @P1")
        .bind(series)
        .run(&mut self.db)
        .await?;
        let query = sql("delete from experiments where guard_series = @P1");
        Ok(query.bind(series).run(&mut self.db).await? > 0)
    }

    async fn guarding(
        &mut self,
        project: &str,
        environment: &str,
        flag: &str,
    ) -> Result<Option<Uuid>> {
        let query = sql("select top 1 guard_series, project from experiments
             where project = @P1 and environment = @P2 and flag = @P3
                 and guard_series is not null");
        let row: Option<(Uuid, String)> =
            query.bind(project).bind(environment).bind(flag).optional(&mut self.db).await?;
        Ok(row.map(|(series, _)| series))
    }

    async fn guards(&mut self) -> Result<Vec<(String, Uuid)>> {
        sql("select project, guard_series from experiments where guard_series is not null")
            .all(&mut self.db)
            .await
    }
}

#[async_trait]
impl Results for Session {
    async fn limit_time(&mut self, time: Duration) -> Result<()> {
        // The pool removes the first one after the transaction.
        let locks = i32::try_from(time.as_millis()).unwrap_or(i32::MAX);
        self.db.send(&format!("set lock_timeout {locks}"), vec![]).await?;
        let seconds = time.as_millis().div_ceil(1_000);
        self.db.limit = Some(u32::try_from(seconds).unwrap_or(u32::MAX));
        Ok(())
    }

    async fn plan(&mut self, project: &str, key: &str) -> Result<Option<ExperimentPlan>> {
        // The time for the statistics is limited only by `limit_time`.
        self.db.patient = true;
        type Row = (Uuid, String, String, Json<Vec<Metric>>, Option<Json<BTreeMap<String, u32>>>);
        let row = sql("select id, environment, control_variant, metrics, allocation
             from experiments where project = @P1 and [key] = @P2
                 and guard_series is null");
        let row: Option<Row> = row.bind(project).bind(key).optional(&mut self.db).await?;
        Ok(row.map(|(id, environment, control_variant, metrics, allocation)| ExperimentPlan {
            id,
            environment,
            control_variant,
            metrics: metrics.0,
            allocation: allocation.map(|weights| weights.0).unwrap_or_default(),
        }))
    }

    async fn units(&mut self, experiment: Uuid) -> Result<BTreeMap<String, i64>> {
        let rows = sql("select variant, count(*) from exposures
             where experiment = @P1 and multiple = 0 group by variant");
        let rows: Vec<(String, i64)> = rows.bind(experiment).all(&mut self.db).await?;
        Ok(rows.into_iter().collect())
    }

    async fn exposures(
        &mut self,
        experiment: Uuid,
        after: &str,
        limit: i64,
    ) -> Result<Vec<ExposureRow>> {
        let rows = sql("select top (@P3) unit, variant, multiple,
                 datediff_big(millisecond, '1970-01-01', first_at) as first_at
             from exposures where experiment = @P1 and unit > @P2 order by unit");
        rows.bind(experiment).bind(after.as_bytes()).bind(limit).all(&mut self.db).await
    }

    async fn count_excluded(&mut self, experiment: Uuid) -> Result<i64> {
        let count = sql("select count(*) from exposures where experiment = @P1 and multiple = 1");
        count.bind(experiment).one(&mut self.db).await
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
        sql("select x.variant, count_big(*) as units, sum(t.value) as sum,
                 sum(t.value * t.value) as sum_of_squares,
                 sum(b.value) as sum_before, sum(b.value * b.value) as sum_of_squares_before,
                 sum(t.value * b.value) as sum_of_products,
                 count_big(iif(b.value <> 0, 1, null)) as covered
             from exposures x cross apply (
                 select cast(iif(@P1 = 1, iif(count(*) > 0, 1, 0), coalesce(sum(
                     iif(abs(m.value) between 1e-100 and @P2, m.value, null)), 0)) as float)
                     as value
                 from metric_events m
                 where m.project = @P3 and m.environment = @P4 and m.name = @P5
                     and m.unit = x.unit and m.at >= x.first_at) t
             cross apply (
                 select cast(iif(@P1 = 1, iif(count(*) > 0, 1, 0), coalesce(sum(
                     iif(abs(m.value) between 1e-100 and @P2, m.value, null)), 0)) as float)
                     as value
                 from metric_events m
                 where m.project = @P3 and m.environment = @P4 and m.name = @P5
                     and m.unit = x.unit and m.at < x.first_at
                     and m.at >= dateadd(day, -@P7, x.first_at)) b
             where x.experiment = @P6 and x.multiple = 0 group by x.variant")
        .bind(kind == MetricKind::Conversion)
        .bind(max_value)
        .bind(project)
        .bind(&plan.environment)
        .bind(event.as_bytes())
        .bind(plan.id)
        .bind(before_days)
        .all(&mut self.db)
        .await
    }

    async fn events_today(&mut self, project: &str) -> Result<i64> {
        let count = sql("select cast(count as bigint) from stored_events
             where project = @P1 and day = cast(sysutcdatetime() as date)");
        let count: Option<i64> = count.bind(project).optional(&mut self.db).await?;
        Ok(count.unwrap_or(0))
    }
}
