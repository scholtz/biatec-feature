use std::collections::BTreeMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use biatec_proto::MAX_METRIC_VALUE;
use biatec_proto::sync::{MetricEvent, ReportEventsRequest};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::time::Instant;
use uuid::Uuid;

use super::installation::own_flag;
use super::{Body, created};
use crate::App;
use crate::auth::{Checked, Principal, Role};
use crate::change::{
    AuditEntry, audit, current_config, lock_project, republish, republish_within_limits,
};
use crate::db::{ExperimentState, ExperimentSummary, Experiments, Results, Timestamp, Transaction};
use crate::error::{Error, Result};
use crate::limits::{self, Limit, RESULTS_TIME};
use crate::messages::Message;
use crate::model::{NewExperiment, Serve, valid_key};
use crate::stats::{Paired, SRM_THRESHOLD, Sample, compare, cuped, sample_ratio};

/// What the unit did in these days before its exposure explains what it does after.
/// The texts of the GUI, the guide and the specification say 14 as well.
const BEFORE_DAYS: i64 = 14;

pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<ExperimentSummary>>> {
    principal.require_view(&project)?;
    let mut experiments = app.db.experiments(&project).await?;
    experiments.retain(|e| principal.sees(&project, &e.experiment.environment));
    Ok(Json(experiments))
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
    principal.recheck(&mut *tx, Role::Editor, Some(&project), Some(&body.environment)).await?;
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
    // Metrics are collected from now on, so that the result has the time before the start.
    republish(&mut *tx, &project).await?;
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
    within_reach(&principal, &project, &experiment.environment, &key)?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    principal
        .recheck(&mut *tx, Role::Editor, Some(&project), Some(&experiment.environment))
        .await?;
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
    within_reach(&principal, &project, &experiment.environment, &key)?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    principal
        .recheck(&mut *tx, Role::Editor, Some(&project), Some(&experiment.environment))
        .await?;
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
    within_reach(&principal, &project, &experiment.environment, &key)?;
    principal.require(Role::Editor, Some(&project), Some(&experiment.environment))?;
    principal
        .recheck(&mut *tx, Role::Editor, Some(&project), Some(&experiment.environment))
        .await?;
    if experiment.status == "running" {
        return Err(Error::Conflict(Message::ExperimentRunning));
    }
    tx.delete_experiment(experiment.id).await?;
    finish(tx, &principal, &project, &key, "experiment.delete", &experiment).await
}

/// An experiment of an environment out of reach does not exist for the caller.
fn within_reach(principal: &Principal, project: &str, environment: &str, key: &str) -> Result<()> {
    let missing =
        || Error::NotFound(Message::ExperimentNotFound { experiment: key.to_owned().into() });
    principal.sees(project, environment).then_some(()).ok_or_else(missing)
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
    // Before the work, with `plan`, which locks nothing.
    let mut tx = app.db.begin().await?;
    if let Some(plan) = Results::plan(&mut *tx, &project, &key).await? {
        within_reach(&principal, &project, &plan.environment, &key)?;
    }
    drop(tx);
    let name = format!("{project} {key}");
    let Some(turn) = &principal.turn else {
        let mut tx = app.db.begin().await?;
        let results = calculate(&mut *tx, &project, &key, None).await?;
        return checked_results(&principal, &project, &key, results);
    };
    let (db, asked) = (app.db.clone(), (project.clone(), key.clone()));
    let work = async move {
        let (project, key) = asked;
        let mut tx = db.begin().await?;
        calculate(&mut *tx, &project, &key, Some(RESULTS_TIME)).await
    };
    let results = turn.results(name, work).await?;
    // It can have taken a minute, and the caller can have lost the rights meanwhile.
    if let Some(checked) = parts.extensions.get::<Checked>() {
        checked.again(&parts, &app).await?;
    }
    checked_results(&principal, &project, &key, results)
}

/// Also for what was calculated, which may be of an experiment that was made meanwhile.
fn checked_results(
    principal: &Principal,
    project: &str,
    key: &str,
    results: Value,
) -> Result<Json<Value>> {
    let environment = results["environment"].as_str().unwrap_or_default();
    within_reach(principal, project, environment, key)?;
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
        let totals = source
            .totals(project, &plan, &metric.event, metric.kind, MAX_METRIC_VALUE, BEFORE_DAYS)
            .await?;
        let covered: BTreeMap<String, i64> =
            totals.iter().map(|t| (t.variant.clone(), t.covered)).collect();
        let samples: BTreeMap<String, Paired> = totals
            .into_iter()
            .map(|t| {
                let outcome =
                    Sample { units: t.units as f64, sum: t.sum, sum_of_squares: t.sum_of_squares };
                let paired = Paired {
                    outcome,
                    sum_before: t.sum_before,
                    sum_of_squares_before: t.sum_of_squares_before,
                    sum_of_products: t.sum_of_products,
                };
                (t.variant, paired)
            })
            .collect();
        let of = |variant: &str| samples.get(variant).copied().unwrap_or_default();
        let baseline = of(&plan.control_variant);
        let variants: Vec<Value> = plan
            .allocation
            .keys()
            .map(|variant| {
                let paired = of(variant);
                let sample = paired.outcome;
                let treated = *variant != plan.control_variant;
                let comparison = treated.then(|| compare(baseline.outcome, sample)).flatten();
                // With what the units did before, the same difference is more certain.
                let adjusted = treated.then(|| cuped(baseline, paired)).flatten().and_then(|a| {
                    let mut comparison = compare(a.control, a.treatment)?;
                    // The adjusted mean of the control is not what it did, so the lift
                    // relates to the real one.
                    let real = baseline.outcome.mean();
                    comparison.lift = (real != 0.0).then(|| comparison.difference / real.abs());
                    Some((a, comparison))
                });
                let decisive = adjusted.as_ref().map(|(_, c)| c).or(comparison.as_ref());
                let verdict = decisive.map(|c| {
                    let better = (c.difference > 0.0) != metric.lower_is_better;
                    match (c.sequential_p_value < 0.05, better) {
                        (false, _) => "inconclusive",
                        (true, true) => "better",
                        (true, false) => "worse",
                    }
                });
                let adjusted = adjusted.map(|(a, comparison)| {
                    json!({ "comparison": comparison, "theta": a.theta,
                            "correlation": a.correlation })
                });
                json!({ "variant": variant, "units": sample.units, "mean": sample.mean(),
                        "units_with_history": covered.get(variant).copied().unwrap_or(0),
                        "comparison": comparison, "adjusted": adjusted, "verdict": verdict,
                        "verdict_basis": if adjusted.is_some() { "cuped" } else { "plain" } })
            })
            .collect();
        out.push(json!({ "metric": metric, "variants": variants }));
    }
    Ok(json!({
        "environment": plan.environment,
        "control": plan.control_variant,
        "units": units,
        "excluded_units": excluded,
        "sample_ratio": { "p_value": ratio, "mismatch": ratio.is_some_and(|p| p < SRM_THRESHOLD) },
        "metrics": out,
    }))
}

#[derive(Deserialize)]
pub struct Page {
    after: Option<String>,
    limit: Option<i64>,
}

/// Units with the variant that they saw first. A data warehouse hashes its own
/// identifiers like `biatec_proto::unit` does and joins them with these.
pub async fn exposures(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
    Query(page): Query<Page>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let limit = page.limit.unwrap_or(1_000).clamp(1, 5_000);
    let mut tx = app.db.begin().await?;
    let missing =
        || Error::NotFound(Message::ExperimentNotFound { experiment: key.clone().into() });
    let plan = Results::plan(&mut *tx, &project, &key).await?.ok_or_else(missing)?;
    within_reach(&principal, &project, &plan.environment, &key)?;
    // Hashes of identifiers can be guessed for known identifiers, so not everybody gets them.
    principal.require(Role::Editor, Some(&project), Some(&plan.environment))?;
    let rows = tx.exposures(plan.id, page.after.as_deref().unwrap_or(""), limit).await?;
    // Another page exists unless this one is short.
    let next = (rows.len() as i64 == limit).then(|| rows.last().map(|r| r.unit.clone())).flatten();
    let units: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let at = Timestamp::from_unix_micros(i128::from(r.first_at) * 1_000);
            json!({ "unit": r.unit, "variant": r.variant, "multiple": r.multiple, "first_at": at })
        })
        .collect();
    Ok(Json(json!({ "units": units, "next": next })))
}

const MAX_IMPORT: usize = 1_000;
/// Events from a warehouse can be a day ahead of this clock.
const AHEAD: i64 = 86_400;
/// The year 2000. Databases refuse the very old, and nothing older is kept.
const EARLIEST: i64 = 946_684_800;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Import {
    events: Vec<ImportedEvent>,
    /// Sending the same batch again, after a lost answer, adds nothing.
    batch: Option<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportedEvent {
    /// One of the events of the metrics of the experiment.
    event: String,
    /// The identifier that the application gives to OpenFeature.
    targeting_key: Option<String>,
    /// Instead of the targeting key: its hash, 32 hexadecimal characters.
    unit: Option<String>,
    /// 1 by default.
    value: Option<f64>,
    /// RFC 3339.
    at: String,
}

/// Events from a data warehouse, for a draft or running experiment. They count like
/// those from the SDKs, also within the limit of events per day.
pub async fn import(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
    Body(body): Body<Import>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    if body.events.is_empty() || body.events.len() > MAX_IMPORT {
        return Err(Error::Invalid(Message::ImportEvents { max: MAX_IMPORT.to_string().into() }));
    }
    let mut tx = app.db.begin().await?;
    let missing =
        || Error::NotFound(Message::ExperimentNotFound { experiment: key.clone().into() });
    let state = tx.experiment(&project, &key).await?.ok_or_else(missing)?;
    within_reach(&principal, &project, &state.environment, &key)?;
    principal.require(Role::Editor, Some(&project), Some(&state.environment))?;
    principal.recheck(&mut *tx, Role::Editor, Some(&project), Some(&state.environment)).await?;
    if state.status == "stopped" {
        return Err(Error::Conflict(Message::ExperimentStopped));
    }
    let plan = Results::plan(&mut *tx, &project, &key).await?.ok_or_else(missing)?;
    let latest = app.clock.unix() + AHEAD;
    let mut metrics = Vec::with_capacity(body.events.len());
    for event in body.events {
        if !plan.metrics.iter().any(|m| m.event == event.event) {
            return Err(Error::Invalid(Message::ImportEventName { event: event.event.into() }));
        }
        let unit = event.unit.as_ref().map(|unit| unit.to_ascii_lowercase());
        let unit = match (&unit, &event.targeting_key) {
            (Some(unit), None)
                if unit.len() == 32
                    && unit.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                unit.clone()
            }
            (None, Some(key)) if (1..=700).contains(&key.len()) && !key.contains('\0') => {
                biatec_proto::unit(&project, key)
            }
            _ => return Err(Error::Invalid(Message::ImportUnit)),
        };
        let value = event.value.unwrap_or(1.0);
        if !value.is_finite() || value.abs() > MAX_METRIC_VALUE {
            return Err(Error::Invalid(Message::ImportValue));
        }
        let at = OffsetDateTime::parse(event.at.trim(), &Rfc3339)
            .ok()
            .filter(|at| (EARLIEST..=latest).contains(&at.unix_timestamp()))
            .ok_or(Error::Invalid(Message::ImportTime))?;
        let timestamp_ms = at.unix_timestamp() * 1_000 + i64::from(at.millisecond());
        metrics.push(MetricEvent {
            project: project.clone(),
            name: plan
                .metrics
                .iter()
                .find(|m| m.event == event.event)
                .map_or_else(String::new, |m| m.event.clone()),
            unit,
            value,
            timestamp_ms,
            fields_json: String::new(),
        });
    }
    // Recorded first: an import over the limit of the day must not be stored. The store has
    // its own transaction, and this one must not hold a connection meanwhile.
    let entry = AuditEntry {
        actor: &principal.name,
        action: "experiment.import",
        project: Some(&project),
        environment: Some(&state.environment),
        target: &key,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    let request = ReportEventsRequest { metrics, ..Default::default() };
    // Another project or experiment can use the same number, and edges share the table.
    let batch = body.batch.map_or_else(Uuid::new_v4, |batch| {
        let hash = biatec_proto::sha256(format!("{project}\0{key}\0{batch}"));
        Uuid::from_slice(&hash[..16]).unwrap_or(batch)
    });
    crate::events::store(&*app.db, batch, &state.environment, request).await?;
    Ok(StatusCode::ACCEPTED)
}
