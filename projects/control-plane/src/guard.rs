//! Rollouts that watch metrics. While a step runs, the units that have the new variant are
//! compared with those that have the old one. Harm stops the rollout, and the next step waits
//! until both groups are large enough to tell.
//!
//! Every step is measured afresh: units move to the new variant as its share grows, and one
//! measurement over several steps would compare groups that were not formed by chance.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use biatec_proto::MAX_METRIC_VALUE;
use serde::Serialize;
use serde_json::json;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::{info, warn};
use uuid::Uuid;

use crate::api::turning_back;
use crate::auth::OPERATOR;
use crate::change::{
    Approval, AuditEntry, audit, current_config, execute, find_flag, lock_project, republish,
    republish_within_limits, share_of,
};
use crate::db::{
    Database, ExperimentPlan, GuardWindow, NewGuard, NextDue, Results, Transaction, Waiting,
};
use crate::error::{Error, Result};
use crate::limits::{EVENTS_PER_DAY, RESULTS_TIME};
use crate::model::{Change, Guard, GuardAction};
use crate::schedule::permanent;
use crate::stats::{MIN_UNITS, SRM_THRESHOLD, Sample, compare, sample_ratio};

/// Stricter than for an experiment: every step and every metric is another chance of a false
/// alarm.
const ALPHA: f64 = 0.01;
const ROUND: Duration = Duration::from_secs(10);
/// How long after one look at the metrics the next one starts.
const JUDGE: Duration = Duration::from_secs(60);
/// How many projects are judged at the same time.
const AT_ONCE: usize = 4;
/// How long a step that lacks data waits before it is looked at again, in seconds.
const WAIT: i64 = 60;
const UNREAD: &str = "waiting: the metrics cannot be read, and harm is not noticed meanwhile";
/// Said to all readers of the project, so without what the server refused: that can name other
/// environments.
const UNMEASURABLE: &str = "it cannot be measured: the log of the server says why";
const FULL: &str = "waiting: the daily limit of events is reached";
/// Who the audit log says has stopped a rollout.
const ACTOR: &str = "metric guard";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Healthy,
    /// Too little to tell.
    Waiting,
    Harm,
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricReading {
    pub event: String,
    /// Means per unit of the old and of the new variant.
    pub control: f64,
    pub treatment: f64,
    /// Valid however often it is looked at. None while there is too little to compare.
    pub p_value: Option<f64>,
    pub harm: bool,
}

/// What one step shows so far.
#[derive(Debug, Clone, Serialize)]
pub struct Reading {
    pub state: State,
    /// In English, as the reason of a failed change.
    pub reason: Option<String>,
    pub control_units: i64,
    pub treatment_units: i64,
    pub metrics: Vec<MetricReading>,
}

/// The step of a guarded rollout that has not run yet, after at least one that has.
struct Step {
    next: Waiting,
    guard: Guard,
    environment: String,
    flag: String,
    from: String,
    to: String,
    previous: u32,
}

/// With `locking`, under the lock of the project, the step stays as it is until the transaction
/// ends. Without, nobody who changes the rollout has to wait for this look.
async fn pending(
    tx: &mut dyn Transaction,
    project: &str,
    series: Uuid,
    locking: bool,
) -> Result<Option<Step>> {
    let next = if locking {
        tx.next_step(project, series).await?
    } else {
        tx.see_step(project, series).await?
    };
    let Some(next) = next else { return Ok(None) };
    let changes = serde_json::from_value::<Vec<Change>>(next.changes.clone()).ok();
    let Some([Change::GuardedRollout { flag, environment, from, to, previous, guard, .. }]) =
        changes.as_deref()
    else {
        return Ok(None);
    };
    // Before the first step nobody has the new variant.
    if *previous == 0 {
        return Ok(None);
    }
    Ok(Some(Step {
        guard: guard.clone(),
        environment: environment.clone(),
        flag: flag.clone(),
        from: from.clone(),
        to: to.clone(),
        previous: *previous,
        next,
    }))
}

/// What the flag of a step is like now.
#[derive(PartialEq)]
enum Flag {
    /// As the step before left it: the two variants can be compared.
    Ready,
    /// As it was left, but its split is not served: switched off, archived or custom targeting.
    Off,
    /// Changed, gone, or an experiment has its split: applying the step says so.
    Other,
}

async fn flag_of(tx: &mut dyn Transaction, project: &str, step: &Step) -> Result<Flag> {
    if tx.running_with(project, &step.flag, Some(&step.environment)).await?.is_some() {
        return Ok(Flag::Other);
    }
    let config = match current_config(tx, project, &step.flag, &step.environment).await {
        Ok((config, _)) => config,
        Err(Error::NotFound(_)) => return Ok(Flag::Other),
        Err(error) => return Err(error),
    };
    if share_of(&config.fallthrough, &step.from, &step.to) != Some(step.previous) {
        return Ok(Flag::Other);
    }
    // Archived flags are not sent to edges.
    let archived = find_flag(tx, project, &step.flag).await?.archived;
    // Custom targeting is served in place of the split, and takes no part in measurements.
    let served = config.enabled && !archived && config.custom.is_none();
    Ok(if served { Flag::Ready } else { Flag::Off })
}

fn measures(window: &GuardWindow, step: &Step) -> bool {
    window.flag == step.flag
        && window.environment == step.environment
        && window.allocation.get(&step.to) == Some(&step.previous)
}

/// The step whose measurement is wanted, and another series whose window it takes over. A flag
/// has one measurement in an environment, because an edge records for one. A rollout that waits
/// takes it from one that is paused.
async fn wanted(
    tx: &mut dyn Transaction,
    project: &str,
    series: Uuid,
    locking: bool,
) -> Result<Option<(Step, Option<Uuid>)>> {
    let Some(step) = pending(tx, project, series, locking).await? else { return Ok(None) };
    // Stopped because it cannot be measured: nothing is tried again until a person resumes it.
    let given_up =
        step.next.status == "paused" && step.next.outcome.as_deref() == Some(UNMEASURABLE);
    if given_up || flag_of(tx, project, &step).await? != Flag::Ready {
        return Ok(None);
    }
    let other = tx.guarding(project, &step.environment, &step.flag).await?;
    let Some(other) = other.filter(|other| *other != series) else {
        return Ok(Some((step, None)));
    };
    let waits = |step: &Step| step.next.status == "waiting";
    if !waits(&step) || pending(tx, project, other, locking).await?.as_ref().is_some_and(waits) {
        return Ok(None);
    }
    Ok(Some((step, Some(other))))
}

/// What is measured has to be what the rollout says now: one window for the share that the step
/// before left, and none when there is no step to hold back.
async fn reconcile(db: &dyn Database, project: &str, series: Uuid) -> Result<()> {
    // First without the lock: mostly nothing has to change.
    let mut tx = db.begin().await?;
    let step = wanted(&mut *tx, project, series, false).await?;
    let window = tx.guard(series).await?;
    let right = match (&window, &step) {
        (Some(window), Some((step, _))) => measures(window, step),
        (None, None) => true,
        _ => false,
    };
    tx.rollback().await?;
    if right {
        return Ok(());
    }

    let mut tx = db.begin().await?;
    lock_project(&mut *tx, project).await?;
    let step = wanted(&mut *tx, project, series, true).await?;
    let window = tx.guard(series).await?;
    // None is opened while events are dropped: it would be judged on what is left of them.
    if window.is_none() && tx.events_today(project).await? >= EVENTS_PER_DAY {
        return Ok(tx.rollback().await?);
    }
    let changed = match (window, step) {
        (Some(window), Some((step, _))) if measures(&window, &step) => false,
        (window, step) => {
            let mut closed = window.is_some() && tx.close_guard(series).await?;
            if let Some((step, other)) = &step {
                if let Some(other) = other {
                    closed |= tx.close_guard(*other).await?;
                }
                let new = NewGuard {
                    id: Uuid::new_v4(),
                    series,
                    project,
                    environment: &step.environment,
                    flag: &step.flag,
                    from: &step.from,
                    to: &step.to,
                    share: step.previous,
                    metrics: &step.guard.metrics,
                };
                tx.open_guard(&new).await?;
            }
            closed || step.is_some()
        }
    };
    if !changed {
        return Ok(tx.rollback().await?);
    }
    // A window makes the snapshot larger, as a started experiment does. Without one it only
    // gets smaller, which nothing may stop.
    if tx.guard(series).await?.is_some() {
        republish_within_limits(&mut *tx, project).await?;
    } else {
        republish(&mut *tx, project).await?;
    }
    Ok(tx.commit().await?)
}

/// Whether every unit has the same value, as far as sums of fractions can tell.
fn constant(sample: Sample) -> bool {
    let spread = sample.sum_of_squares * sample.units - sample.sum * sample.sum;
    spread <= 1e-9 * (sample.sum * sample.sum).max(1.0)
}

/// The next statement ends in time.
async fn hurry(results: &mut dyn Results, end: Instant) -> Result<()> {
    let left = end.saturating_duration_since(Instant::now());
    if left.as_millis() == 0 {
        return Err(Error::Unavailable("the metrics of a rollout take too long".into()));
    }
    Ok(results.limit_time(left).await?)
}

/// Compares the two variants of a step. Fails when that cannot be read, and then nothing goes on.
pub async fn read(
    results: &mut dyn Results,
    project: &str,
    window: &GuardWindow,
    guard: &Guard,
) -> Result<Reading> {
    let end = Instant::now() + RESULTS_TIME;
    hurry(results, end).await?;
    let plan = ExperimentPlan {
        id: window.id,
        environment: window.environment.clone(),
        control_variant: window.from.clone(),
        metrics: Vec::new(),
        allocation: window.allocation.clone(),
    };
    let units = results.units(window.id).await?;
    let treatment = window.allocation.keys().find(|variant| **variant != window.from);
    let treatment = treatment.ok_or_else(|| Error::Internal("a guard without variants".into()))?;
    let of = |variant: &String| units.get(variant).copied().unwrap_or(0);
    let (control_units, treatment_units) = (of(&window.from), of(treatment));

    let mut metrics = Vec::new();
    for metric in &guard.metrics {
        hurry(results, end).await?;
        let totals =
            results.totals(project, &plan, &metric.event, metric.kind, MAX_METRIC_VALUE, 0).await?;
        let samples: BTreeMap<String, Sample> = totals
            .into_iter()
            .map(|t| {
                let sample =
                    Sample { units: t.units as f64, sum: t.sum, sum_of_squares: t.sum_of_squares };
                (t.variant, sample)
            })
            .collect();
        let of = |variant: &String| samples.get(variant).copied().unwrap_or_default();
        let (control, new) = (of(&window.from), of(treatment));
        let comparison = compare(control, new);
        let worse =
            |difference: f64| difference != 0.0 && (difference > 0.0) == metric.lower_is_better;
        let harm = match &comparison {
            Some(c) => worse(c.difference) && c.sequential_p_value < ALPHA,
            // The test needs a spread. Without any, as when every unit of one variant fails
            // and none of the other, a difference between enough units is not chance.
            None => {
                control.units >= MIN_UNITS
                    && new.units >= MIN_UNITS
                    && constant(control)
                    && constant(new)
                    // Sums of fractions of different sizes differ in the last digits.
                    && (new.mean() - control.mean()).abs()
                        > 1e-9 * new.mean().abs().max(control.mean().abs())
                    && worse(new.mean() - control.mean())
            }
        };
        metrics.push(MetricReading {
            event: metric.event.clone(),
            control: control.mean(),
            treatment: new.mean(),
            p_value: comparison.map(|c| c.sequential_p_value),
            harm,
        });
    }

    let weights: Vec<(f64, f64)> = window
        .allocation
        .iter()
        .map(|(variant, weight)| (of(variant) as f64, f64::from(*weight)))
        .collect();
    let mismatch = sample_ratio(&weights).is_some_and(|p| p < SRM_THRESHOLD);
    let harmed: Vec<&str> = metrics.iter().filter(|m| m.harm).map(|m| m.event.as_str()).collect();
    let min = i64::from(guard.min_units);
    // Harm counts also while the next step would still have to wait.
    // What is not stored any more cannot show harm.
    let full = results.events_today(project).await? >= EVENTS_PER_DAY;
    let (state, reason) = if !harmed.is_empty() {
        (State::Harm, Some(format!("significantly worse: {}", harmed.join(", "))))
    } else if full {
        (State::Waiting, Some(FULL.to_owned()))
    } else if control_units < min || treatment_units < min {
        let reason = format!(
            "waiting for data: {control_units} and {treatment_units} of {min} units per variant"
        );
        (State::Waiting, Some(reason))
    } else if mismatch {
        let reason = "waiting: the groups do not have the sizes that the step gives them";
        (State::Waiting, Some(reason.to_owned()))
    } else {
        (State::Healthy, None)
    };
    Ok(Reading { state, reason, control_units, treatment_units, metrics })
}

/// The measurement of the step that is next, when it measures what the rollout is at now.
async fn current(
    db: &dyn Database,
    project: &str,
    series: Uuid,
) -> Result<Option<(Uuid, Reading)>> {
    let mut tx = db.begin().await?;
    let step = pending(&mut *tx, project, series, false).await?;
    let window = tx.guard(series).await?;
    // The statistics can take long, and must not hold the rows of the schedule.
    tx.rollback().await?;
    let (Some(step), Some(window)) = (step, window) else { return Ok(None) };
    if !measures(&window, &step) {
        return Ok(None);
    }
    let mut tx = db.begin().await?;
    let reading = read(&mut *tx, project, &window, &step.guard).await?;
    tx.rollback().await?;
    Ok(Some((window.id, reading)))
}

/// What the step that is next shows so far, when something measures it.
pub async fn measured(db: &dyn Database, project: &str, series: Uuid) -> Result<Option<Reading>> {
    Ok(current(db, project, series).await?.map(|(_, reading)| reading))
}

/// Stops the rollout for what the window has shown.
async fn act(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    window: Uuid,
    reason: &str,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let step = pending(&mut *tx, project, series, false).await?;
    tx.rollback().await?;
    let Some(step) = step else { return Ok(()) };
    let mut why = reason.to_owned();
    // What a person has paused stays as it is: the harm is only noted.
    if step.guard.action == GuardAction::Rollback && step.next.status == "waiting" {
        match turn_back(db, project, series, window, reason).await {
            Ok(()) => return Ok(()),
            // A paused rollout is not turned back any more, so a fault that passes must not
            // pause it: the step stays as it is, and this is tried again.
            Err(error) if !permanent(&error) => return Err(error),
            Err(error) => {
                warn!(%project, ?error, "the guard cannot turn back, and pauses");
                // Why can name what is in other environments, which not every reader may see.
                why = format!("{reason}; it could not be turned back");
            }
        }
    }
    pause(db, project, series, Some(window), &why).await
}

/// The step that is next, under the lock of its project, when `window` still measures it.
async fn locked(
    tx: &mut dyn Transaction,
    project: &str,
    series: Uuid,
    window: Option<Uuid>,
) -> Result<Option<Step>> {
    lock_project(tx, project).await?;
    let organization = tx.owner_of(project).await?.unwrap_or_else(|| OPERATOR.into());
    tx.lock_organization(&organization).await?;
    // Changes of a blocked organization wait.
    if organization != OPERATOR && tx.organization(&organization).await?.blocked {
        return Ok(None);
    }
    let same = tx.guard(series).await?.map(|current| current.id) == window;
    if !same {
        return Ok(None);
    }
    pending(tx, project, series, true).await
}

async fn pause(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    window: Option<Uuid>,
    reason: &str,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let Some(step) = locked(&mut *tx, project, series, window).await? else {
        return Ok(tx.rollback().await?);
    };
    let id = step.next.id;
    let waited = step.next.status == "waiting";
    if waited {
        tx.set_paused(project, id, Some(series), true).await?;
        let entry = AuditEntry {
            actor: ACTOR,
            action: "schedule.pause",
            project: Some(project),
            environment: Some(&step.environment),
            target: &step.next.title,
            after: Some(json!({ "id": id, "guard": reason })),
            ..Default::default()
        };
        audit(&mut *tx, entry).await?;
    }
    // Noted already, perhaps with more, such as that it could not be turned back.
    if !waited && step.next.outcome.as_deref().is_some_and(|noted| noted.starts_with(reason)) {
        return Ok(tx.rollback().await?);
    }
    // Also for one that a person has paused: it should not be resumed without knowing.
    tx.note_waiting(id, reason, false).await?;
    tx.commit().await?;
    if waited {
        info!(%project, %reason, "a guarded rollout is paused");
    }
    Ok(())
}

async fn turn_back(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    window: Uuid,
    reason: &str,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let step = locked(&mut *tx, project, series, Some(window)).await?;
    // A person may have paused it meanwhile.
    let Some(step) = step.filter(|step| step.next.status == "waiting") else {
        return Ok(tx.rollback().await?);
    };
    let id = step.next.id;
    let change = turning_back(&mut *tx, project, series).await?;
    // Only what was approved with the rollout goes on without a second person.
    let approval = if step.next.approved { Approval::Given } else { Approval::Missing };
    let outcome = format!("turned back by the metric guard, {reason}");
    tx.settle_schedule(id, "cancelled", Some(&outcome)).await?;
    tx.stop_series(series, id, &outcome).await?;
    tx.close_guard(series).await?;
    match change {
        Some(change) => execute(&mut *tx, ACTOR, project, vec![change], approval).await?,
        None => republish(&mut *tx, project).await?,
    }
    let entry = AuditEntry {
        actor: ACTOR,
        action: "schedule.rollback",
        project: Some(project),
        environment: Some(&step.environment),
        target: &step.next.title,
        after: Some(json!({ "id": id, "guard": reason })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    info!(%project, %reason, "a guarded rollout is turned back");
    Ok(())
}

/// Whether a step may run now.
pub enum Gate {
    /// It watches nothing, or applying it says why it cannot run.
    Open,
    /// Its metrics allow it, as this measurement has seen them.
    Measured(Uuid),
    /// Held back, or the rollout is stopped.
    Closed,
}

/// Looked at before the lock of the project is taken, because it can take long.
pub async fn gate(db: &dyn Database, next: &NextDue) -> Result<Gate> {
    let Some(series) = next.series else { return Ok(Gate::Open) };
    let project = next.project.as_str();
    let mut tx = db.begin().await?;
    let step = pending(&mut *tx, project, series, false).await?;
    let step = step.filter(|step| step.next.id == next.id);
    let flag = match &step {
        Some(step) => flag_of(&mut *tx, project, step).await?,
        None => Flag::Other,
    };
    let window = tx.guard(series).await?;
    tx.rollback().await?;
    // Where the step cannot run anyway, applying it says why.
    let Some(step) = step.filter(|_| flag != Flag::Other) else { return Ok(Gate::Open) };
    // From here on it is known to watch metrics, so that a fault can say so.
    let decided = decide(db, project, series, next.id, &step, flag, window).await;
    if decided.is_err() {
        let note = "waiting: the step could not be checked, and is tried again";
        note_while_waiting(db, project, series, next.id, note, false).await?;
    }
    decided
}

async fn decide(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    id: Uuid,
    step: &Step,
    flag: Flag,
    window: Option<GuardWindow>,
) -> Result<Gate> {
    // Switched off because of the new variant, maybe: its share must not grow meanwhile.
    if flag == Flag::Off {
        hold(
            db,
            project,
            series,
            id,
            "waiting: the flag is switched off, archived or has custom targeting",
        )
        .await?;
        return Ok(Gate::Closed);
    }
    let reading = match window.filter(|window| measures(window, step)) {
        Some(_) => current(db, project, series).await?,
        None => {
            // The same as the measuring loop does, whichever of the two comes first.
            match reconcile(db, project, series).await {
                Err(error) if permanent(&error) => {
                    warn!(%project, ?error, "cannot measure a guarded rollout");
                    stop_unwatched(db, project, series).await?;
                    return Ok(Gate::Closed);
                }
                other => other?,
            }
            None
        }
    };
    let reason = match reading {
        Some((window, Reading { state: State::Healthy, .. })) => return Ok(Gate::Measured(window)),
        Some((window, Reading { state: State::Harm, reason, .. })) => {
            act(db, project, series, window, reason.as_deref().unwrap_or_default()).await?;
            return Ok(Gate::Closed);
        }
        Some((_, reading)) => reading.reason.unwrap_or_default(),
        None => unmeasured(db, project, series, step).await?.to_owned(),
    };
    hold(db, project, series, id, &reason).await?;
    Ok(Gate::Closed)
}

/// Why there is nothing to read yet.
async fn unmeasured(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    step: &Step,
) -> Result<&'static str> {
    let mut tx = db.begin().await?;
    let other = tx.guarding(project, &step.environment, &step.flag).await?;
    tx.rollback().await?;
    let mut tx = db.begin().await?;
    let full = tx.events_today(project).await? >= EVENTS_PER_DAY;
    tx.rollback().await?;
    Ok(match other {
        Some(other) if other != series => "waiting: another rollout measures this flag",
        _ if full => FULL,
        _ => "waiting for data: the measurement of the step before has just started",
    })
}

async fn hold(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    id: Uuid,
    reason: &str,
) -> Result<()> {
    let mut tx = db.begin().await?;
    tx.hold_back(id, WAIT).await?;
    tx.commit().await?;
    // The metrics could be read, so earlier faults do not add up to giving the step up.
    note_while_waiting(db, project, series, id, reason, true).await
}

/// Not on one that was paused meanwhile: there a note says why the guard stopped it.
async fn note_while_waiting(
    db: &dyn Database,
    project: &str,
    series: Uuid,
    id: Uuid,
    note: &str,
    anew: bool,
) -> Result<()> {
    let mut tx = db.begin().await?;
    lock_project(&mut *tx, project).await?;
    let next = tx.next_step(project, series).await?;
    if next.is_some_and(|step| step.id == id && step.status == "waiting") {
        tx.note_waiting(id, note, anew).await?;
    }
    Ok(tx.commit().await?)
}

/// Under the lock of the project, before a step is applied: whether what the gate saw still
/// holds. A person may have acted while the metrics were read, also so that a step that could not
/// run then can run now. A step that watches metrics never runs without them.
pub async fn still_open(
    tx: &mut dyn Transaction,
    project: &str,
    series: Uuid,
    window: Option<Uuid>,
) -> Result<bool> {
    let Some(step) = pending(tx, project, series, true).await? else { return Ok(true) };
    match flag_of(tx, project, &step).await? {
        // Applying it says why it cannot run.
        Flag::Other => Ok(true),
        Flag::Off => Ok(false),
        Flag::Ready => {
            let current = tx.guard(series).await?.map(|current| current.id);
            Ok(window.is_some() && current == window)
        }
    }
}

/// The guarded rollouts, and those whose windows are left over from before.
async fn rollouts(db: &dyn Database) -> Result<Vec<(String, Uuid)>> {
    let mut tx = db.begin().await?;
    let mut rollouts = tx.guarded_series().await?;
    rollouts.extend(tx.guards().await?);
    tx.rollback().await?;
    rollouts.sort();
    rollouts.dedup();
    Ok(rollouts)
}

async fn discard(db: &dyn Database, project: &str, series: Uuid, window: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    if locked(&mut *tx, project, series, Some(window)).await?.is_none() {
        return Ok(tx.rollback().await?);
    }
    tx.close_guard(series).await?;
    republish(&mut *tx, project).await?;
    Ok(tx.commit().await?)
}

/// A rollout that cannot be watched does not stay out as if it were.
async fn stop_unwatched(db: &dyn Database, project: &str, series: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let window = tx.guard(series).await?.map(|window| window.id);
    tx.rollback().await?;
    pause(db, project, series, window, UNMEASURABLE).await
}

/// Opens and closes the windows as the rollouts go on.
async fn measure(db: &dyn Database) -> Result<()> {
    for (project, series) in rollouts(db).await? {
        // One that cannot be looked at must not keep the others from it.
        if let Err(error) = reconcile(db, &project, series).await {
            warn!(%project, ?error, "cannot measure a guarded rollout");
            if permanent(&error)
                && let Err(error) = stop_unwatched(db, &project, series).await
            {
                warn!(%project, ?error, "cannot pause a guarded rollout");
            }
        }
    }
    Ok(())
}

/// Looks at the metrics of all guarded rollouts, and stops those that do harm. Several projects
/// at once, so that one with much data does not delay all others.
async fn judge(db: &Arc<dyn Database>) -> Result<()> {
    let mut projects: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
    for (project, series) in rollouts(&**db).await? {
        projects.entry(project).or_default().push(series);
    }
    let mut judged = JoinSet::new();
    for (project, all) in projects {
        if judged.len() == AT_ONCE {
            judged.join_next().await;
        }
        let db = db.clone();
        judged.spawn(async move {
            for series in all {
                if let Err(error) = judge_one(&*db, &project, series).await {
                    warn!(%project, ?error, "cannot judge a guarded rollout");
                }
            }
        });
    }
    while judged.join_next().await.is_some() {}
    Ok(())
}

async fn judge_one(db: &dyn Database, project: &str, series: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let step = pending(&mut *tx, project, series, false).await?;
    tx.rollback().await?;
    // Stopped already, and a person knows why: nothing more to find out.
    let Some(step) = step else { return Ok(()) };
    if step.next.status == "paused" && step.next.outcome.is_some() {
        return Ok(());
    }
    let id = step.next.id;
    match current(db, project, series).await {
        Ok(Some((window, reading))) if reading.state == State::Harm => {
            act(db, project, series, window, reading.reason.as_deref().unwrap_or_default()).await
        }
        // Judged one last time. What follows is dropped, so the step starts anew tomorrow.
        Ok(Some((window, reading))) if reading.reason.as_deref() == Some(FULL) => {
            discard(db, project, series, window).await
        }
        // Read again, or nothing to read any more.
        Ok(_) if step.next.outcome.as_deref() == Some(UNREAD) => {
            note_while_waiting(db, project, series, id, "", false).await
        }
        Ok(_) => Ok(()),
        // The step may be due only in days: whoever planned it has to hear of this now.
        Err(error) => {
            note_while_waiting(db, project, series, id, UNREAD, false).await?;
            Err(error)
        }
    }
}

/// One round over all guarded rollouts. With `judging`, their metrics are looked at as well.
pub async fn tend(db: &Arc<dyn Database>, judging: bool) -> Result<()> {
    measure(&**db).await?;
    if judging {
        judge(db).await?;
    }
    Ok(())
}

/// Safe to run on every replica. Never returns.
pub async fn run(db: Arc<dyn Database>) {
    // Apart from each other: looking at metrics can take long, and the windows must not wait.
    let measuring = async {
        loop {
            tokio::time::sleep(ROUND).await;
            if let Err(error) = measure(&*db).await {
                warn!(?error, "guarded rollouts have to wait");
            }
        }
    };
    let judging = async {
        loop {
            tokio::time::sleep(JUDGE).await;
            if let Err(error) = judge(&db).await {
                warn!(?error, "guarded rollouts cannot be judged");
            }
        }
    };
    tokio::join!(measuring, judging);
}
