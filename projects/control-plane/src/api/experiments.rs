use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::db::Json as Jsonb;
use crate::db::{self, Db, Tx};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use biatec_proto::MAX_METRIC_VALUE;
use serde_json::{Value, json};
use uuid::Uuid;

use super::installation::own_flag;
use super::{Body, created};
use crate::App;
use crate::auth::{Checked, Principal, Role};
use crate::change::{
    AuditEntry, audit, current_config, lock_project, republish, republish_within_limits,
};
use crate::error::{Error, Result};
use crate::limits::{self, Limit, RESULTS_TIME};
use crate::messages::Message;
use crate::model::{Metric, MetricKind, NewExperiment, Serve, valid_key};
use crate::stats::{SRM_THRESHOLD, Sample, compare, sample_ratio};

pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let rows: Vec<Value> = db::query_as(
        "select id, project, key, name, hypothesis, environment, flag, control_variant, metrics,
             status, allocation, created_at, started_at, stopped_at,
             (select count(*) from exposures where experiment = e.id) as units
         from experiments e where project = $1 order by created_at desc",
    )
    .bind(project)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
}

pub async fn create(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<NewExperiment>,
) -> Result<Response> {
    principal.require(Role::Editor, Some(&project), Some(&body.environment))?;
    if !own_flag(&app, "experiments", true) {
        return Err(Error::Forbidden(Message::ExperimentsOff));
    }
    if !valid_key(&body.key) {
        return Err(Error::Invalid(Message::InvalidKey));
    }
    if !body.metrics.iter().any(|m| !m.guardrail) {
        return Err(Error::Invalid(Message::MetricRequired));
    }
    if body.metrics.iter().any(|m| m.event.is_empty() || m.event.len() > 100) {
        return Err(Error::Invalid(Message::MetricEventLength));
    }
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    if body.metrics.len() > limits::METRICS && limits::is_limited(&mut tx, &project).await? {
        return Err(limits::reached(limits::METRICS as i64));
    }
    let id = Uuid::new_v4();
    db::query(
        "insert into experiments (id, project, key, name, hypothesis, environment, flag,
             control_variant, metrics)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(&project)
    .bind(&body.key)
    .bind(&body.name)
    .bind(&body.hypothesis)
    .bind(&body.environment)
    .bind(&body.flag)
    .bind(&body.control_variant)
    .bind(Jsonb(&body.metrics))
    .execute(&mut tx)
    .await?;
    let row: Value = db::query_as(
        "select id, project, key, name, hypothesis, environment, flag, control_variant, metrics,
             status, allocation, created_at, started_at, stopped_at
         from experiments where id = $1",
    )
    .bind(id)
    .fetch_one(&mut tx)
    .await?;
    limits::in_project(&mut tx, &project, Limit::Experiments).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "experiment.create",
        project: Some(&project),
        environment: Some(&body.environment),
        target: &body.key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(created(row))
}

struct Experiment {
    id: Uuid,
    environment: String,
    flag: String,
    control: String,
    status: String,
}

async fn find(tx: &mut Tx, project: &str, key: &str) -> Result<Experiment> {
    let row: Option<(Uuid, String, String, String, String)> = db::query_as(
        "select id, environment, flag, control_variant, status from experiments
         where project = $1 and key = $2 for update",
    )
    .bind(project)
    .bind(key)
    .fetch_optional(tx)
    .await?;
    let (id, environment, flag, control, status) =
        row.ok_or_else(|| Error::NotFound(Message::ExperimentNotFound { experiment: key.into() }))?;
    Ok(Experiment { id, environment, flag, control, status })
}

pub async fn start(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    let experiment = find(&mut tx, &project, &key).await?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    if experiment.status != "draft" {
        return Err(Error::Conflict(Message::ExperimentNotDraft));
    }
    let (config, _) =
        current_config(&mut tx, &project, &experiment.flag, &experiment.environment).await?;
    let split = match (&config.fallthrough, &config.custom) {
        (Serve::Split { split, .. }, None) if config.enabled => split,
        _ => {
            return Err(Error::Conflict(Message::ExperimentNeedsSplit));
        }
    };
    let mut allocation: BTreeMap<&str, u32> = BTreeMap::new();
    for part in split.iter().filter(|p| p.weight > 0) {
        *allocation.entry(&part.variant).or_default() += part.weight;
    }
    if allocation.len() < 2 || !allocation.contains_key(experiment.control.as_str()) {
        return Err(Error::Conflict(Message::ExperimentNeedsControl));
    }
    db::query(
        "update experiments set status = 'running', started_at = now(), allocation = $2
         where id = $1",
    )
    .bind(experiment.id)
    .bind(Jsonb(&allocation))
    .execute(&mut tx)
    .await?;
    finish(tx, &principal, &project, &key, "experiment.start", &experiment).await
}

pub async fn stop(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    let experiment = find(&mut tx, &project, &key).await?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    if experiment.status != "running" {
        return Err(Error::Conflict(Message::ExperimentNotRunning));
    }
    db::query("update experiments set status = 'stopped', stopped_at = now() where id = $1")
        .bind(experiment.id)
        .execute(&mut tx)
        .await?;
    finish(tx, &principal, &project, &key, "experiment.stop", &experiment).await
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    let experiment = find(&mut tx, &project, &key).await?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    if experiment.status == "running" {
        return Err(Error::Conflict(Message::ExperimentRunning));
    }
    db::query("delete from experiments where id = $1").bind(experiment.id).execute(&mut tx).await?;
    finish(tx, &principal, &project, &key, "experiment.delete", &experiment).await
}

async fn finish(
    mut tx: Tx,
    principal: &Principal,
    project: &str,
    key: &str,
    action: &str,
    experiment: &Experiment,
) -> Result<StatusCode> {
    let entry = AuditEntry {
        actor: &principal.name,
        action,
        project: Some(project),
        environment: Some(&experiment.environment),
        target: key,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    match action {
        // A running experiment adds its rules with all segments written out.
        "experiment.start" => republish_within_limits(&mut tx, project).await?,
        _ => republish(&mut tx, project).await?,
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn results(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
    parts: Parts,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let name = format!("{project} {key}");
    let Some(turn) = &principal.turn else {
        return calculate(&app.db, &project, &key, None).await.map(Json);
    };
    let db = app.db.clone();
    let work = async move { calculate(&db, &project, &key, Some(RESULTS_TIME)).await };
    let results = turn.results(name, work).await?;
    // It can have taken a minute, and the caller can have lost the rights meanwhile.
    if let Some(checked) = parts.extensions.get::<Checked>() {
        checked.again(&parts, &app).await?;
    }
    Ok(Json(results))
}

/// The next statement ends in time.
async fn hurry(tx: &mut Tx, end: Option<Instant>) -> Result<()> {
    let Some(end) = end else { return Ok(()) };
    let left = end.saturating_duration_since(Instant::now());
    if left.as_millis() == 0 {
        return Err(Error::Unavailable("the results take too long".into()));
    }
    Ok(tx.limit_time(left).await?)
}

async fn calculate(db: &Db, project: &str, key: &str, time: Option<Duration>) -> Result<Value> {
    let end = time.map(|time| Instant::now() + time);
    let mut tx = db.begin().await?;
    hurry(&mut tx, end).await?;
    type Row = (Uuid, String, String, Jsonb<Vec<Metric>>, Option<Jsonb<BTreeMap<String, u32>>>);
    let row: Option<Row> = db::query_as(
        "select id, environment, control_variant, metrics, allocation from experiments
         where project = $1 and key = $2",
    )
    .bind(project)
    .bind(key)
    .fetch_optional(&mut tx)
    .await?;
    let (id, environment, control, metrics, allocation) =
        row.ok_or_else(|| Error::NotFound(Message::ExperimentNotFound { experiment: key.into() }))?;
    let allocation = allocation.map(|a| a.0).unwrap_or_default();

    let units: Vec<(String, i64)> = db::query_as(
        "select variant, count(*) from exposures where experiment = $1 and not multiple group by 1",
    )
    .bind(id)
    .fetch_all(&mut tx)
    .await?;
    let units: BTreeMap<String, i64> = units.into_iter().collect();
    hurry(&mut tx, end).await?;
    let excluded: i64 =
        db::query_scalar("select count(*) from exposures where experiment = $1 and multiple")
            .bind(id)
            .fetch_one(&mut tx)
            .await?;
    let observed: Vec<(f64, f64)> = allocation
        .iter()
        .map(|(v, weight)| (units.get(v).copied().unwrap_or(0) as f64, f64::from(*weight)))
        .collect();
    let ratio = sample_ratio(&observed);

    let mut out = Vec::new();
    for metric in &metrics.0 {
        hurry(&mut tx, end).await?;
        // Only events after the exposure can be an effect of it.
        let rows: Vec<(String, i64, f64, f64)> = db::query_as(
            "select x.variant, count(*), sum(t.value), sum(t.value * t.value)
             from exposures x cross join lateral (
                 select case when $5 then least(count(*), 1)::float8
                             else coalesce(sum(m.value) filter (
                                 -- The square of others can be out of range.
                                 where abs(m.value) between 1e-100 and $6), 0) end as value
                 from metric_events m
                 where m.project = $2 and m.environment = $3 and m.name = $4
                   and m.unit = x.unit and m.at >= x.first_at) t
             where x.experiment = $1 and not x.multiple group by 1",
        )
        .bind(id)
        .bind(project)
        .bind(&environment)
        .bind(&metric.event)
        .bind(metric.kind == MetricKind::Conversion)
        .bind(MAX_METRIC_VALUE)
        .fetch_all(&mut tx)
        .await?;
        let samples: BTreeMap<String, Sample> = rows
            .into_iter()
            .map(|(variant, n, sum, sum_of_squares)| {
                (variant, Sample { units: n as f64, sum, sum_of_squares })
            })
            .collect();
        let of = |variant: &str| samples.get(variant).copied().unwrap_or_default();
        let baseline = of(&control);
        let variants: Vec<Value> = allocation
            .keys()
            .map(|variant| {
                let sample = of(variant);
                let comparison = (*variant != control).then(|| compare(baseline, sample)).flatten();
                let verdict = comparison.as_ref().map(|c| {
                    let better = (c.difference > 0.0) != metric.lower_is_better;
                    match (c.sequential_p_value < 0.05, better) {
                        (false, _) => "inconclusive",
                        (true, true) => "better",
                        (true, false) => "worse",
                    }
                });
                json!({ "variant": variant, "units": sample.units, "mean": sample.mean(),
                        "comparison": comparison, "verdict": verdict })
            })
            .collect();
        out.push(json!({ "metric": metric, "variants": variants }));
    }
    Ok(json!({
        "control": control,
        "units": units,
        "excluded_units": excluded,
        "sample_ratio": { "p_value": ratio, "mismatch": ratio.is_some_and(|p| p < SRM_THRESHOLD) },
        "metrics": out,
    }))
}
