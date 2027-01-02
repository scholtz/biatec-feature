//! Changes that wait for their time, and rollouts that raise the share of a variant in steps.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tracing::{error, warn};
use uuid::Uuid;

use super::installation::own_flag;
use super::{Body, created};
use crate::App;
use crate::auth::{Checked, Principal, Role};
use crate::change::{
    Approval, AuditEntry, audit, current_config, execute, find_flag, lock_project, republish,
    share_of,
};
use crate::db::{NewRequest, NewSchedule, ScheduleRecord, Transaction};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::{Change, Guard, GuardMetric, Serve};

/// A year. Longer plans are forgotten by the people who made them.
const FURTHEST: i64 = 366 * 24 * 3600;
const MAX_STEPS: usize = 20;

/// Seconds from now until `at`, which has to be in the future.
pub fn seconds_until(app: &App, at: &str) -> Result<i64> {
    let at = OffsetDateTime::parse(at.trim(), &Rfc3339)
        .map_err(|_| Error::Invalid(Message::ScheduleTimeInvalid))?;
    let seconds = at.unix_timestamp() - app.clock.unix();
    if seconds < 1 {
        return Err(Error::Invalid(Message::ScheduleInPast));
    }
    if seconds > FURTHEST {
        return Err(Error::Invalid(Message::ScheduleTooFar));
    }
    Ok(seconds)
}

pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<ScheduleRecord>>> {
    principal.require_view(&project)?;
    let mut schedules = app.db.schedules(&project).await?;
    schedules.retain(|schedule| super::reaches(&principal, &project, schedule.changes.get()));
    // Why one failed can name what is in any environment, also for a change that names none.
    if principal.environments_of(&project).is_some() {
        for schedule in schedules.iter_mut().filter(|schedule| schedule.status == "failed") {
            schedule.outcome = None;
        }
    }
    Ok(Json(schedules))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    title: String,
    /// When to apply the changes, as in RFC 3339, `2027-03-01T08:00:00Z`.
    at: String,
    /// Applied together at that time, or not at all.
    changes: Vec<Change>,
}

fn require_editor(principal: &Principal, project: &str, changes: &[Change]) -> Result<()> {
    for change in changes {
        principal.require(Role::Editor, Some(project), super::flags::scope(change))?;
    }
    Ok(())
}

/// For environments that need no approval. The others need a change request with a time.
pub async fn schedule(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<Schedule>,
) -> Result<Response> {
    if body.title.trim().is_empty() || body.changes.is_empty() {
        return Err(Error::Invalid(Message::ProposalIncomplete));
    }
    require_editor(&principal, &project, &body.changes)?;
    super::flags::without_guards(&body.changes)?;
    let seconds = seconds_until(&app, &body.at)?;
    // Mistakes are reported to the person who schedules, not at the time.
    let mut trial = app.db.begin().await?;
    execute(&mut *trial, &principal.name, &project, body.changes.clone(), Approval::Missing)
        .await?;
    trial.rollback().await?;

    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    for change in &body.changes {
        principal
            .recheck(&mut *tx, Role::Editor, Some(&project), super::flags::scope(change))
            .await?;
    }
    let id = Uuid::new_v4();
    let new = NewSchedule {
        id,
        project: &project,
        title: body.title.trim(),
        changes: &body.changes,
        due_in_seconds: seconds,
        series: None,
        approved: false,
        author_id: &principal.id,
        person: principal.person.as_deref(),
        author: &principal.name,
    };
    tx.insert_schedule(&new).await?;
    limits::in_project(&mut *tx, &project, Limit::Schedules).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "schedule.create",
        project: Some(&project),
        target: body.title.trim(),
        after: Some(json!({ "at": body.at, "changes": body.changes })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id })))
}

/// Whoever may schedule it may cancel, pause and resume it: this checks that, and returns the
/// series of the change. To let an approved change run again needs what approving it does, an
/// approver who is not its author, or a pause would let one person choose when it goes live.
async fn managed(
    tx: &mut dyn Transaction,
    principal: &Principal,
    project: &str,
    id: Uuid,
    resuming: bool,
) -> Result<(Option<Uuid>, String)> {
    lock_project(tx, project).await?;
    let waiting = tx.waiting_schedule(project, id).await?;
    // One for an environment that the caller cannot see is answered like one that is not there,
    // and the list shows the same ones.
    let waiting =
        waiting.filter(|waiting| super::reaches(principal, project, &waiting.changes.to_string()));
    let waiting = waiting.ok_or(Error::Conflict(Message::ScheduleNotWaiting))?;
    // Before the roles: nobody else could resume it either.
    if resuming && waiting.status != "paused" {
        return Err(Error::Conflict(Message::ScheduleNotPaused));
    }
    let role = if resuming && waiting.approved {
        // The rule of approving: a person who is known, and another one than the author.
        let author = super::flags::person_of(&waiting.author_id, waiting.person.as_deref());
        match (author, &principal.person) {
            (Some(author), Some(person)) if author != person => Role::Approver,
            (Some(_), Some(_)) => return Err(Error::Forbidden(Message::SecondPersonRequired)),
            _ => return Err(Error::Forbidden(Message::PersonUnknown)),
        }
    } else {
        Role::Editor
    };
    let changes = serde_json::from_value::<Vec<Change>>(waiting.changes).ok();
    // As for scheduling it: the role in the environments that it changes. What cannot be read
    // can change any of them, so it needs the role in the whole project.
    let scopes: Vec<_> = match &changes {
        Some(changes) => changes.iter().map(super::flags::scope).collect(),
        None => vec![None],
    };
    for environment in scopes {
        principal.require(role, Some(project), environment)?;
        principal.recheck(tx, role, Some(project), environment).await?;
    }
    // A rollout is named without the number of the step that was used to reach it.
    let title = match (waiting.series, waiting.title.rsplit_once(" (")) {
        (Some(_), Some((name, _))) => name.to_owned(),
        _ => waiting.title,
    };
    Ok((waiting.series, title))
}

/// The rest of a rollout is cancelled with its step.
pub async fn cancel(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    let (series, title) = managed(&mut *tx, &principal, &project, id, false).await?;
    // What is paused is cancelled like what waits.
    tx.set_paused(&project, id, series, false).await?;
    tx.settle_schedule(id, "cancelled", Some("cancelled by a person")).await?;
    if let Some(series) = series {
        tx.stop_series(series, id, "a step of the rollout was cancelled").await?;
    }
    let entry = AuditEntry {
        actor: &principal.name,
        action: "schedule.cancel",
        project: Some(&project),
        target: &title,
        after: Some(json!({ "id": id })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops the rest of a rollout and serves the old variant again, when the flag is as the last
/// step left it. Where that needs approval, it is a change request.
///
/// The steps are paused first, so that none of them runs meanwhile. Then they are cancelled and
/// the flag is changed together. When that does not work, for whatever reason, they stay paused:
/// turning back can be tried again, and the answer says why it did not work this time.
pub async fn rollback(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
) -> Result<Json<serde_json::Value>> {
    principal.require_view(&project)?;
    // Proposing needs a person. Without one, and where approval is needed, nothing is paused.
    if principal.person.is_none() {
        refuse_proposal(&app, &principal, &project, id).await?;
    }
    let mut tx = app.db.begin().await?;
    let (series, title) = managed(&mut *tx, &principal, &project, id, false).await?;
    let series = series.ok_or(Error::Conflict(Message::ScheduleNotRollout))?;
    // Where turning back is refused, nothing is paused either, and neither where there is
    // nothing to turn back.
    let change = back(&mut *tx, &project, series).await?;
    if change.is_some() && tx.set_paused(&project, id, Some(series), true).await? > 0 {
        let entry = AuditEntry {
            actor: &principal.name,
            action: "schedule.pause",
            project: Some(&project),
            target: &title,
            after: Some(json!({ "id": id, "turningBack": true })),
            ..Default::default()
        };
        audit(&mut *tx, entry).await?;
    }
    tx.commit().await?;

    let turned = match turn_back(&app, &principal, &project, id, false).await {
        Err(Error::ApprovalRequired) => turn_back(&app, &principal, &project, id, true).await,
        other => other,
    };
    Ok(Json(match turned {
        Ok(mode) => json!({ "mode": mode }),
        Err(error) => {
            // Somebody else may have turned it back or cancelled it meanwhile: then it is not
            // paused, and saying so would be wrong.
            // When even that cannot be read, it was paused a moment ago.
            let held = holds(&app, &project, series).await;
            if !held.inspect_err(|fault| warn!(%project, ?fault, "cannot look")).unwrap_or(true) {
                return Err(error);
            }
            if matches!(error, Error::Internal(_) | Error::Unavailable(_)) {
                // It is answered as a success, so nothing else reports the fault.
                error!(%project, ?error, "the rollout is paused, and could not be turned back");
            } else {
                warn!(%project, ?error, "the rollout is paused, and could not be turned back");
            }
            json!({ "mode": "paused", "reason": error.message().localized() })
        }
    }))
}

/// Refuses where turning back would have to be proposed, found out as by doing it: only what
/// applications observe needs approval.
async fn refuse_proposal(app: &App, principal: &Principal, project: &str, id: Uuid) -> Result<()> {
    let mut trial = app.db.begin().await?;
    let (series, _) = managed(&mut *trial, principal, project, id, false).await?;
    let series = series.ok_or(Error::Conflict(Message::ScheduleNotRollout))?;
    let outcome = match back(&mut *trial, project, series).await? {
        Some(change) => {
            execute(&mut *trial, &principal.name, project, vec![change], Approval::Missing).await
        }
        None => Ok(()),
    };
    trial.rollback().await?;
    // Any other refusal can come before the one for approval, so it is answered here too.
    match outcome {
        Err(Error::ApprovalRequired) => Err(Error::Forbidden(Message::PersonUnknown)),
        other => other,
    }
}

/// Whether the rollout still has paused steps.
async fn holds(app: &App, project: &str, series: Uuid) -> Result<bool> {
    let mut tx = app.db.begin().await?;
    let next = tx.next_step(project, series).await?;
    tx.rollback().await?;
    Ok(next.is_some_and(|step| step.status == "paused"))
}

/// Cancels the steps and changes the flag back, or proposes to, all in one. Returns which it was.
async fn turn_back(
    app: &App,
    principal: &Principal,
    project: &str,
    id: Uuid,
    propose: bool,
) -> Result<&'static str> {
    let mut tx = app.db.begin().await?;
    let (series, title) = managed(&mut *tx, principal, project, id, false).await?;
    let series = series.ok_or(Error::Conflict(Message::ScheduleNotRollout))?;
    let change = back(&mut *tx, project, series).await?;
    // What is paused is cancelled like what waits.
    tx.set_paused(project, id, Some(series), false).await?;
    tx.settle_schedule(id, "cancelled", Some("stopped to turn back")).await?;
    tx.stop_series(series, id, "stopped to turn back").await?;
    let (action, mode) = match change {
        // With no step run, or the old variant served already, there is nothing to turn back.
        None => ("schedule.cancel", "unchanged"),
        Some(change) if propose => {
            propose_back(&mut *tx, principal, project, &title, &change).await?;
            ("schedule.rollback", "proposed")
        }
        Some(change) => {
            let changes = vec![change];
            execute(&mut *tx, &principal.name, project, changes, Approval::Missing).await?;
            ("schedule.rollback", "applied")
        }
    };
    let entry = AuditEntry {
        actor: &principal.name,
        action,
        project: Some(project),
        target: &title,
        after: Some(json!({ "id": id, "mode": mode })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(mode)
}

async fn propose_back(
    tx: &mut dyn Transaction,
    principal: &Principal,
    project: &str,
    title: &str,
    change: &Change,
) -> Result<()> {
    let person = principal.person.as_deref();
    person.ok_or(Error::Forbidden(Message::PersonUnknown))?;
    // No words: the rest of the title is in the language of whoever planned the rollout.
    let title = format!("↩ {title}");
    let request = NewRequest {
        id: Uuid::new_v4(),
        project,
        title: &title,
        changes: std::slice::from_ref(change),
        author_id: &principal.id,
        person,
        author: &principal.name,
        apply_in_seconds: None,
        series: None,
    };
    tx.insert_request(&request).await?;
    limits::in_project(tx, project, Limit::ChangeRequests).await?;
    // Approvers learn of it as of any other proposal.
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.create",
        project: Some(project),
        target: &title,
        after: Some(serde_json::to_value(std::slice::from_ref(change))?),
        ..Default::default()
    };
    audit(tx, entry).await
}

/// The change that turns the rollout back, none when no step has changed the flag.
pub(crate) async fn back(
    tx: &mut dyn Transaction,
    project: &str,
    series: Uuid,
) -> Result<Option<Change>> {
    let next = tx.next_step(project, series).await?;
    let next = next.ok_or(Error::Conflict(Message::ScheduleNotWaiting))?;
    let changes = serde_json::from_value::<Vec<Change>>(next.changes).ok();
    let Some(
        [
            Change::Rollout { flag, environment, from, to, previous, .. }
            | Change::GuardedRollout { flag, environment, from, to, previous, .. },
        ],
    ) = changes.as_deref()
    else {
        return Err(Error::Conflict(Message::ScheduleNotRollout));
    };
    // No step has run: there is nothing to undo, whatever was done to the flag meanwhile.
    if *previous == 0 {
        return Ok(None);
    }
    let (mut config, version) = current_config(tx, project, flag, environment).await?;
    let share = share_of(&config.fallthrough, from, to);
    // The old variant is served already, whoever saw to that.
    if share == Some(0) {
        return Ok(None);
    }
    // Somebody changed it by hand: that is not undone by turning the rollout back.
    if share != Some(*previous) {
        return Err(Error::Conflict(Message::RolloutNotTurnedBack { flag: flag.into() }));
    }
    config.fallthrough = Serve::Variant { variant: Some(from.clone()) };
    let (flag, environment) = (flag.clone(), environment.clone());
    Ok(Some(Change::FlagConfig { flag, environment, config, version }))
}

/// Nothing of it is applied until it is resumed. A step of a rollout pauses the rest of it.
pub async fn pause(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
) -> Result<StatusCode> {
    set_paused(app, principal, project, id, true).await
}

/// A step whose time has passed is applied at once, and the later ones keep their distance.
pub async fn resume(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
) -> Result<StatusCode> {
    set_paused(app, principal, project, id, false).await
}

async fn set_paused(
    app: App,
    principal: Principal,
    project: String,
    id: Uuid,
    paused: bool,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    let (series, title) = managed(&mut *tx, &principal, &project, id, !paused).await?;
    let changed = tx.set_paused(&project, id, series, paused).await?;
    if changed == 0 {
        let message =
            if paused { Message::ScheduleAlreadyPaused } else { Message::ScheduleNotPaused };
        return Err(Error::Conflict(message));
    }
    let entry = AuditEntry {
        actor: &principal.name,
        action: if paused { "schedule.pause" } else { "schedule.resume" },
        project: Some(&project),
        target: &title,
        after: Some(json!({ "id": id })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    // What a guard has measured belongs to the time before the pause: it starts anew, or it
    // would pause the rollout again for what a person has just looked at.
    if !paused
        && let Some(series) = series
        && tx.close_guard(series).await?
    {
        republish(&mut *tx, &project).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the step of a guarded rollout that runs now shows, for any of its steps that wait.
pub async fn measured(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
    parts: Parts,
) -> Result<Json<serde_json::Value>> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    // Before its rows, as everything that changes them does.
    lock_project(&mut *tx, &project).await?;
    let waiting = tx.waiting_schedule(&project, id).await?;
    let waiting = waiting
        .filter(|waiting| super::reaches(&principal, &project, &waiting.changes.to_string()));
    let series = waiting.and_then(|waiting| waiting.series);
    let series = series.ok_or(Error::Conflict(Message::ScheduleNotWaiting))?;
    let next = tx.next_step(&project, series).await?;
    tx.rollback().await?;
    let changes = next.and_then(|next| serde_json::from_value::<Vec<Change>>(next.changes).ok());
    let Some([Change::GuardedRollout { guard, .. }]) = changes.as_deref() else {
        return Err(Error::Conflict(Message::ScheduleNotRollout));
    };
    // As the results of an experiment: one calculation at a time for each organization.
    let (db, asked) = (app.db.clone(), project.clone());
    let work = async move { Ok(json!(crate::guard::measured(&*db, &asked, series).await?)) };
    let reading = match &principal.turn {
        Some(turn) => {
            let reading = turn.results(format!("{project} guard {series}"), work).await?;
            // It can have taken a while, and the caller can have lost the rights meanwhile.
            if let Some(checked) = parts.extensions.get::<Checked>() {
                checked.again(&parts, &app).await?;
            }
            reading
        }
        None => work.await?,
    };
    Ok(Json(json!({ "guard": guard, "reading": reading })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RolloutStep {
    /// When the share of the variant is raised, as in RFC 3339.
    at: String,
    /// Share of the units that get the variant, more than 0 and at most 100, with up to three
    /// decimals. It has to grow from step to step.
    percent: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rollout {
    title: String,
    flag: String,
    environment: String,
    /// The variant that is rolled out. The flag serves one variant now, and the others stay with
    /// the units that the steps have not reached.
    to: String,
    steps: Vec<RolloutStep>,
    /// Metrics to watch while the steps run. The last step has to be 100 percent, so that
    /// every share below it is followed by a step that the metrics can hold back.
    guard: Option<Guard>,
}

const MAX_METRICS: usize = 5;
const MIN_UNITS: u32 = 30;
const MAX_UNITS: u32 = 1_000_000;

fn check_guard(guard: &Guard, steps: &[RolloutStep]) -> Result<()> {
    // As applications track it: a space that nobody sees would watch nothing.
    let named = |event: &str| !event.is_empty() && event == event.trim() && event.len() <= 100;
    if guard.metrics.is_empty()
        || guard.metrics.len() > MAX_METRICS
        || !guard.metrics.iter().all(|metric| named(&metric.event))
        || guard.metrics.iter().enumerate().any(|(number, metric)| {
            let same =
                |other: &GuardMetric| other.event == metric.event && other.kind == metric.kind;
            guard.metrics[..number].iter().any(same)
        })
    {
        return Err(Error::Invalid(Message::GuardMetrics { max: MAX_METRICS.to_string().into() }));
    }
    if !(MIN_UNITS..=MAX_UNITS).contains(&guard.min_units) {
        return Err(Error::Invalid(Message::GuardUnits {
            min: MIN_UNITS.to_string().into(),
            max: MAX_UNITS.to_string().into(),
        }));
    }
    if steps.len() < 2 || steps.last().and_then(|step| thousandths(step.percent)) != Some(100_000) {
        return Err(Error::Invalid(Message::GuardLastStep));
    }
    Ok(())
}

/// Thousandths of a percent, when `percent` has no finer part.
fn thousandths(percent: f64) -> Option<u32> {
    let scaled = percent * 1000.0;
    let whole = scaled.round();
    (percent.is_finite() && percent > 0.0 && percent <= 100.0 && (scaled - whole).abs() < 1e-6)
        .then_some(whole as u32)
}

/// The steps of a rollout, with the time of each in seconds from now.
async fn plan(
    app: &App,
    tx: &mut dyn Transaction,
    project: &str,
    body: &Rollout,
) -> Result<Vec<(i64, Change)>> {
    if body.title.trim().is_empty() || body.steps.is_empty() || body.steps.len() > MAX_STEPS {
        return Err(Error::Invalid(Message::RolloutSteps { max: MAX_STEPS.to_string().into() }));
    }
    if let Some(guard) = &body.guard {
        // It measures as an experiment does.
        if !own_flag(app, "experiments", true) {
            return Err(Error::Forbidden(Message::ExperimentsOff));
        }
        check_guard(guard, &body.steps)?;
    }
    let flag = find_flag(tx, project, &body.flag).await?;
    let (config, _) = current_config(tx, project, &body.flag, &body.environment).await?;
    let from = match config.fallthrough {
        Serve::Variant { variant: Some(from) } if from != body.to => from,
        _ => return Err(Error::Conflict(Message::RolloutBase { flag: (&body.flag).into() })),
    };
    for variant in [&from, &body.to] {
        if flag.variants.get(variant).is_none() {
            return Err(Error::Invalid(Message::RolloutVariant { variant: variant.into() }));
        }
    }
    let (mut previous, mut last) = (0, 0);
    let mut steps = Vec::new();
    for step in &body.steps {
        let percent = thousandths(step.percent)
            .filter(|percent| *percent > previous)
            .ok_or(Error::Invalid(Message::RolloutPercent))?;
        let seconds = seconds_until(app, &step.at)?;
        if seconds <= last {
            return Err(Error::Invalid(Message::RolloutOrder));
        }
        let (flag, environment) = (body.flag.clone(), body.environment.clone());
        let (from, to) = (from.clone(), body.to.clone());
        let change = match body.guard.clone() {
            Some(guard) => {
                Change::GuardedRollout { flag, environment, from, to, previous, percent, guard }
            }
            None => Change::Rollout { flag, environment, from, to, previous, percent },
        };
        steps.push((seconds, change));
        (previous, last) = (percent, seconds);
    }
    Ok(steps)
}

/// Where a rollout goes: a schedule when nobody has to approve, else change requests.
pub async fn rollout(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<Rollout>,
) -> Result<Response> {
    principal.require(Role::Editor, Some(&project), Some(&body.environment))?;
    let mut trial = app.db.begin().await?;
    let steps = plan(&app, &mut *trial, &project, &body).await?;
    let first = vec![steps[0].1.clone()];
    let approval = execute(&mut *trial, &principal.name, &project, first, Approval::Missing).await;
    trial.rollback().await?;
    let needs_approval = match approval {
        Ok(()) => false,
        Err(Error::ApprovalRequired) => true,
        Err(error) => return Err(error),
    };
    if needs_approval && principal.person.is_none() {
        return Err(Error::Forbidden(Message::PersonUnknown));
    }

    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    principal.recheck(&mut *tx, Role::Editor, Some(&project), Some(&body.environment)).await?;
    let (series, title) = (Uuid::new_v4(), body.title.trim());
    for (number, (seconds, change)) in steps.iter().enumerate() {
        let (id, changes) = (Uuid::new_v4(), std::slice::from_ref(change));
        let title = format!("{title} ({}/{})", number + 1, steps.len());
        if needs_approval {
            let request = NewRequest {
                id,
                project: &project,
                title: &title,
                changes,
                author_id: &principal.id,
                person: principal.person.as_deref(),
                author: &principal.name,
                apply_in_seconds: Some(*seconds),
                series: Some(series),
            };
            tx.insert_request(&request).await?;
            limits::in_project(&mut *tx, &project, Limit::ChangeRequests).await?;
        } else {
            let new = NewSchedule {
                id,
                project: &project,
                title: &title,
                changes,
                due_in_seconds: *seconds,
                series: Some(series),
                approved: false,
                author_id: &principal.id,
                person: principal.person.as_deref(),
                author: &principal.name,
            };
            tx.insert_schedule(&new).await?;
            limits::in_project(&mut *tx, &project, Limit::Schedules).await?;
        }
    }
    let entry = AuditEntry {
        actor: &principal.name,
        action: if needs_approval { "change_request.create" } else { "schedule.rollout" },
        project: Some(&project),
        environment: Some(&body.environment),
        target: &body.flag,
        after: Some(json!({ "to": body.to, "steps": steps.len() })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    let mode = if needs_approval { "proposed" } else { "scheduled" };
    Ok(created(json!({ "series": series, "steps": steps.len(), "mode": mode })))
}
