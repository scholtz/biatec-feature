use std::collections::BTreeMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use biatec_proto::MAX_METRIC_VALUE;
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use super::installation::own_flag;
use super::{Body, created};
use crate::App;
use crate::auth::{Checked, Principal, Role};
use crate::change::{
    AuditEntry, audit, current_config, lock_project, republish, republish_within_limits,
};
use crate::db::{ExperimentState, ExperimentSummary, Experiments, Results, Transaction};
use crate::error::{Error, Result};
use crate::limits::{self, Limit, RESULTS_TIME};
use crate::messages::Message;
use crate::model::{NewExperiment, Serve, valid_key};
use crate::stats::{SRM_THRESHOLD, Sample, compare, sample_ratio};

pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<ExperimentSummary>>> {
    principal.require_view(&project)?;
    Ok(Json(app.db.experiments(&project).await?))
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
    lock_project(&mut *tx, &project).await?;
    if body.metrics.len() > limits::METRICS && limits::is_limited(&mut *tx, &project).await? {
        return Err(limits::reached(limits::METRICS as i64));
    }
    let row = tx.insert_experiment(Uuid::new_v4(), &project, &body).await?;
    let row = serde_json::to_value(row)?;
    limits::in_project(&mut *tx, &project, Limit::Experiments).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "experiment.create",
        project: Some(&project),
        environment: Some(&body.environment),
        target: &body.key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(created(row))
}

async fn find(tx: &mut dyn Experiments, project: &str, key: &str) -> Result<ExperimentState> {
    let missing = || Error::NotFound(Message::ExperimentNotFound { experiment: key.into() });
    tx.experiment(project, key).await?.ok_or_else(missing)
}

pub async fn start(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    let experiment = find(&mut *tx, &project, &key).await?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    if experiment.status != "draft" {
        return Err(Error::Conflict(Message::ExperimentNotDraft));
    }
    let (config, _) =
        current_config(&mut *tx, &project, &experiment.flag, &experiment.environment).await?;
    let split = match (&config.fallthrough, &config.custom) {
        (Serve::Split { split, .. }, None) if config.enabled => split,
        _ => {
            return Err(Error::Conflict(Message::ExperimentNeedsSplit));
        }
    };
    let mut allocation: BTreeMap<String, u32> = BTreeMap::new();
    for part in split.iter().filter(|p| p.weight > 0) {
        *allocation.entry(part.variant.clone()).or_default() += part.weight;
    }
    if allocation.len() < 2 || !allocation.contains_key(&experiment.control_variant) {
        return Err(Error::Conflict(Message::ExperimentNeedsControl));
    }
    tx.start_experiment(experiment.id, &allocation).await?;
    finish(tx, &principal, &project, &key, "experiment.start", &experiment).await
}

pub async fn stop(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    let experiment = find(&mut *tx, &project, &key).await?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    if experiment.status != "running" {
        return Err(Error::Conflict(Message::ExperimentNotRunning));
    }
    tx.stop_experiment(experiment.id).await?;
    finish(tx, &principal, &project, &key, "experiment.stop", &experiment).await
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    let experiment = find(&mut *tx, &project, &key).await?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    if experiment.status == "running" {
        return Err(Error::Conflict(Message::ExperimentRunning));
    }
    tx.delete_experiment(experiment.id).await?;
    finish(tx, &principal, &project, &key, "experiment.delete", &experiment).await
}

async fn finish(
    mut tx: Box<dyn Transaction>,
    principal: &Principal,
    project: &str,
    key: &str,
    action: &str,
    experiment: &ExperimentState,
) -> Result<StatusCode> {
    let entry = AuditEntry {
        actor: &principal.name,
        action,
        project: Some(project),
        environment: Some(&experiment.environment),
        target: key,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    match action {
        // A running experiment adds its rules with all segments written out.
        "experiment.start" => republish_within_limits(&mut *tx, project).await?,
        _ => republish(&mut *tx, project).await?,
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
        let mut tx = app.db.begin().await?;
        return calculate(&mut *tx, &project, &key, None).await.map(Json);
    };
    let db = app.db.clone();
    let work = async move {
        let mut tx = db.begin().await?;
        calculate(&mut *tx, &project, &key, Some(RESULTS_TIME)).await
    };
    let results = turn.results(name, work).await?;
    // It can have taken a minute, and the caller can have lost the rights meanwhile.
    if let Some(checked) = parts.extensions.get::<Checked>() {
        checked.again(&parts, &app).await?;
    }
    Ok(Json(results))
}

/// The next statement ends in time.
async fn hurry(tx: &mut dyn Results, end: Option<Instant>) -> Result<()> {
    let Some(end) = end else { return Ok(()) };
    let left = end.saturating_duration_since(Instant::now());
    if left.as_millis() == 0 {
        return Err(Error::Unavailable("the results take too long".into()));
    }
    Ok(tx.limit_time(left).await?)
}

async fn calculate(
    source: &mut dyn Results,
    project: &str,
    key: &str,
    time: Option<Duration>,
) -> Result<Value> {
    let end = time.map(|time| Instant::now() + time);
    hurry(source, end).await?;
    let missing = || Error::NotFound(Message::ExperimentNotFound { experiment: key.into() });
    let plan = source.plan(project, key).await?.ok_or_else(missing)?;
    let units = source.units(plan.id).await?;
    hurry(source, end).await?;
    let excluded = source.count_excluded(plan.id).await?;
    let observed: Vec<(f64, f64)> = plan
        .allocation
        .iter()
        .map(|(v, weight)| (units.get(v).copied().unwrap_or(0) as f64, f64::from(*weight)))
        .collect();
    let ratio = sample_ratio(&observed);

    let mut out = Vec::new();
    for metric in &plan.metrics {
        hurry(source, end).await?;
        let totals =
            source.totals(project, &plan, &metric.event, metric.kind, MAX_METRIC_VALUE).await?;
        let samples: BTreeMap<String, Sample> = totals
            .into_iter()
            .map(|t| {
                let sample =
                    Sample { units: t.units as f64, sum: t.sum, sum_of_squares: t.sum_of_squares };
                (t.variant, sample)
            })
            .collect();
        let of = |variant: &str| samples.get(variant).copied().unwrap_or_default();
        let baseline = of(&plan.control_variant);
        let variants: Vec<Value> = plan
            .allocation
            .keys()
            .map(|variant| {
                let sample = of(variant);
                let comparison =
                    (*variant != plan.control_variant).then(|| compare(baseline, sample)).flatten();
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
        "control": plan.control_variant,
        "units": units,
        "excluded_units": excluded,
        "sample_ratio": { "p_value": ratio, "mismatch": ratio.is_some_and(|p| p < SRM_THRESHOLD) },
        "metrics": out,
    }))
}
