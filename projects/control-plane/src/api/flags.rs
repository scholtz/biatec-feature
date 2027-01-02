use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_engine::{FlagSet, MAX_DEFINITION_BYTES, MAX_EXPANDED_BYTES};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{Principal, Role};
use crate::change::{
    Approval, AuditEntry, any_is_on, audit, compiled, create_flag, create_flags, current_config,
    execute, find_flag, lock_project, turns_off,
};
use crate::compile::validate_metadata;
use crate::db::{
    ChangeRequestRecord, FlagRecord, FlagSummary, NewRequest, NewSchedule, OpenRequest,
    SegmentRecord, Transaction, UsageRecord,
};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::{Change, FlagConfig, FlagKind, FlagType, FlagUpdate, NewFlag, Segment, Serve};

#[derive(Deserialize)]
pub struct Version {
    /// Version that the edit is based on.
    version: i64,
}

#[derive(Serialize)]
pub struct FlagState {
    enabled: Option<bool>,
    version: i64,
}

#[derive(Serialize)]
pub struct FlagWithStates {
    #[serde(flatten)]
    flag: FlagSummary,
    environments: BTreeMap<String, FlagState>,
}

pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<FlagWithStates>>> {
    principal.require_view(&project)?;
    let flags = app.db.flags(&project).await?;
    let mut states: BTreeMap<String, BTreeMap<String, FlagState>> = BTreeMap::new();
    for state in app.db.flag_states(&project).await? {
        if !principal.sees(&project, &state.environment) {
            continue;
        }
        let environments = states.entry(state.flag).or_default();
        let (enabled, version) = (state.enabled, state.version);
        environments.insert(state.environment, FlagState { enabled, version });
    }
    // Only of the environments that the caller sees.
    let mut last: BTreeMap<String, String> = BTreeMap::new();
    for evaluation in app.db.last_evaluations(&project).await? {
        if principal.sees(&project, &evaluation.environment) {
            let day = last.entry(evaluation.flag).or_default();
            if evaluation.day > *day {
                *day = evaluation.day;
            }
        }
    }
    let flags = flags.into_iter().map(|mut flag| {
        flag.last_evaluated = last.remove(&flag.flag.key);
        let environments = states.remove(&flag.flag.key).unwrap_or_default();
        FlagWithStates { flag, environments }
    });
    Ok(Json(flags.collect()))
}

pub async fn create(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(flag): Body<NewFlag>,
) -> Result<Response> {
    principal.require(Role::Editor, Some(&project), None)?;
    let key = flag.key.clone();
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    principal.recheck(&mut *tx, Role::Editor, Some(&project), None).await?;
    create_flag(&mut *tx, &principal.name, &project, flag, vec![], Approval::Missing).await?;
    tx.commit().await?;
    Ok(created(json!({ "key": key })))
}

#[derive(Serialize)]
pub struct VersionedConfig {
    config: FlagConfig,
    version: i64,
}

#[derive(Serialize)]
pub struct FlagWithConfigs {
    #[serde(flatten)]
    flag: FlagRecord,
    environments: BTreeMap<String, VersionedConfig>,
}

pub async fn read(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
) -> Result<Json<FlagWithConfigs>> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    let flag = find_flag(&mut *tx, &project, &key).await?;
    let mut environments = BTreeMap::new();
    for environment in tx.environment_keys().await? {
        if !principal.sees(&project, &environment) {
            continue;
        }
        let (config, version) = current_config(&mut *tx, &project, &key, &environment).await?;
        environments.insert(environment, VersionedConfig { config, version });
    }
    Ok(Json(FlagWithConfigs { flag, environments }))
}

pub async fn update(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag)): Path<(String, String)>,
    Query(query): Query<Version>,
    Body(update): Body<FlagUpdate>,
) -> Result<StatusCode> {
    let change = Change::Flag { flag, update, version: query.version };
    direct(&app, &principal, &project, change).await
}

pub async fn configure(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag, environment)): Path<(String, String, String)>,
    Query(query): Query<Version>,
    Body(config): Body<FlagConfig>,
) -> Result<StatusCode> {
    let change = Change::FlagConfig { flag, environment, config, version: query.version };
    direct(&app, &principal, &project, change).await
}

/// Environment that a change is limited to, `None` if it affects all.
pub(crate) fn scope(change: &Change) -> Option<&str> {
    match change {
        Change::FlagConfig { environment, .. }
        | Change::Rollout { environment, .. }
        | Change::GuardedRollout { environment, .. } => Some(environment),
        _ => None,
    }
}

/// A step that watches metrics belongs to a rollout. Alone there would be nothing to hold back.
pub(crate) fn without_guards(changes: &[Change]) -> Result<()> {
    if changes.iter().any(|change| matches!(change, Change::GuardedRollout { .. })) {
        return Err(Error::Invalid(Message::GuardOnlyInRollout));
    }
    Ok(())
}

async fn direct(
    app: &App,
    principal: &Principal,
    project: &str,
    change: Change,
) -> Result<StatusCode> {
    principal.require(Role::Editor, Some(project), scope(&change))?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, project).await?;
    principal.recheck(&mut *tx, Role::Editor, Some(project), scope(&change)).await?;
    execute(&mut *tx, &principal.name, project, vec![change], Approval::Missing).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn kill(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag, environment)): Path<(String, String, String)>,
) -> Result<StatusCode> {
    principal.require(Role::Approver, Some(&project), Some(&environment))?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    principal.recheck(&mut *tx, Role::Approver, Some(&project), Some(&environment)).await?;
    let (mut config, version) = current_config(&mut *tx, &project, &flag, &environment).await?;
    if config.enabled {
        config.enabled = false;
        let change = Change::FlagConfig { flag, environment, config, version };
        execute(&mut *tx, &principal.name, &project, vec![change], Approval::Given).await?;
        tx.commit().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require(Role::Editor, Some(&project), None)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    principal.recheck(&mut *tx, Role::Editor, Some(&project), None).await?;
    let before = tx.flag(&project, &flag).await?.filter(|flag| flag.archived);
    let before = before.ok_or(Error::Conflict(Message::FlagNotArchived))?;
    tx.delete_flag(&project, &flag).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "flag.delete",
        project: Some(&project),
        target: &flag,
        before: Some(serde_json::to_value(before)?),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn usage(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag)): Path<(String, String)>,
) -> Result<Json<Vec<UsageRecord>>> {
    principal.require_view(&project)?;
    let mut usage = app.db.usage(&project, &flag).await?;
    usage.retain(|day| principal.sees(&project, &day.environment));
    Ok(Json(usage))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trial {
    environment: String,
    flag: String,
    /// OpenFeature evaluation context, with `targetingKey`.
    #[serde(default)]
    context: Map<String, Value>,
}

pub async fn evaluate(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(trial): Body<Trial>,
) -> Result<Json<Value>> {
    principal.require(Role::Viewer, Some(&project), Some(&trial.environment))?;
    let content = compiled(&*app.db, &project, &trial.environment).await?;
    let flags =
        FlagSet::parse(&content.flag_configuration).map_err(|e| Error::Internal(e.to_string()))?;
    let context = Value::Object(trial.context);
    let e = flags
        .evaluate(&trial.flag, &context, app.clock.unix())
        .map_err(|e| Error::Invalid(e.into()))?;
    Ok(Json(json!({ "value": e.value, "variant": e.variant, "reason": e.reason })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlagdImport {
    /// Environments that receive state and targeting. Elsewhere the flags are
    /// created switched off.
    environments: Vec<String>,
    /// flagd definition with `flags` and optionally `$evaluators`.
    definition: Value,
}

pub async fn import_flagd(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<FlagdImport>,
) -> Result<Response> {
    principal.require(Role::Editor, Some(&project), None)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    principal.recheck(&mut *tx, Role::Editor, Some(&project), None).await?;
    tx.savepoint().await?;
    let mut result = import_flags(&mut *tx, &principal.name, &project, &body, true).await;
    if matches!(&result, Err(Error::Invalid(message)) if message.is_too_large()) {
        // Metadata must not stop the import.
        tx.undo().await?;
        result = import_flags(&mut *tx, &principal.name, &project, &body, false).await;
    }
    let out = result?;
    tx.commit().await?;
    Ok(created(out))
}

fn metadata_of(object: &Value) -> Map<String, Value> {
    let mut metadata = object["metadata"].as_object().cloned().unwrap_or_default();
    // The edge adds the name of the project itself.
    metadata.remove("flagSetId");
    metadata
}

fn usable(with_metadata: bool, name: &str, value: &Value) -> bool {
    with_metadata && validate_metadata(&[(name.to_owned(), value.clone())].into()).is_ok()
}

/// Metadata of the whole document applies to every flag in it. Also returns what cannot be
/// used, under the flag `*`.
pub(crate) fn shared_metadata(
    definition: &Value,
    with_metadata: bool,
) -> (Map<String, Value>, BTreeSet<(String, String)>) {
    let mut ignored = BTreeSet::new();
    let mut shared = metadata_of(definition);
    shared.retain(|name, value| {
        let keep = usable(with_metadata, name, value);
        if !keep {
            ignored.insert(("*".to_owned(), name.clone()));
        }
        keep
    });
    (shared, ignored)
}

/// One flag of a flagd definition, for one environment.
pub(crate) struct FlagdFlag {
    pub flag_type: FlagType,
    pub variants: BTreeMap<String, Value>,
    pub metadata: BTreeMap<String, Value>,
    pub config: FlagConfig,
    /// Names of metadata that cannot be used.
    pub ignored: Vec<String>,
}

/// `budget` bounds what the references to `$evaluators` expand to, over all flags.
pub(crate) fn read_flagd(
    flag: &Value,
    evaluators: &Map<String, Value>,
    budget: &mut usize,
    shared: &Map<String, Value>,
    with_metadata: bool,
) -> std::result::Result<FlagdFlag, Message> {
    let variants: BTreeMap<String, Value> = serde_json::from_value(flag["variants"].clone())
        .map_err(|e| Message::InvalidJson { detail: e.to_string().into() })?;
    let flag_type = variants.values().next().and_then(FlagType::of);
    let flag_type = flag_type.ok_or(Message::UnknownVariantType)?;
    // Taken for no targeting, a mistake here would give everyone the default variant.
    if flag.get("targeting").is_some_and(|t| !t.is_null() && !t.is_object()) {
        return Err(Message::InvalidJson { detail: "targeting is not an object".into() });
    }
    let targeting = flag.get("targeting").filter(|t| t.as_object().is_some_and(|t| !t.is_empty()));
    let custom = targeting
        .map(|t| biatec_engine::inline_references(t, evaluators, budget))
        .transpose()
        .map_err(Message::from)?;
    // The metadata of the flag itself wins.
    let own = metadata_of(flag);
    let inherited = shared.clone().into_iter().filter(|(name, _)| !own.contains_key(name));
    let (mut metadata, mut ignored) = (BTreeMap::new(), Vec::new());
    for (name, value) in own.clone().into_iter().chain(inherited) {
        metadata.insert(name.clone(), value.clone());
        // Alone, or together with the others.
        if !usable(with_metadata, &name, &value) || validate_metadata(&metadata).is_err() {
            metadata.remove(&name);
            ignored.push(name);
        }
    }
    let config = FlagConfig {
        enabled: flag["state"] == "ENABLED",
        off_variant: None,
        rules: vec![],
        fallthrough: Serve::Variant { variant: flag["defaultVariant"].as_str().map(str::to_owned) },
        custom,
    };
    Ok(FlagdFlag { flag_type, variants, metadata, config, ignored })
}

/// Bytes in all flags of an import. Metadata of disabled flags are not in a
/// snapshot, but would be in the way when somebody switches the flags on.
const MAX_IMPORTED_METADATA: usize = MAX_DEFINITION_BYTES / 4;

async fn import_flags(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    body: &FlagdImport,
    with_metadata: bool,
) -> Result<Value> {
    let invalid = |key: &str, problem: Message| {
        Error::Invalid(Message::InFlag { flag: key.into(), problem: problem.into() })
    };
    let flags = body.definition["flags"]
        .as_object()
        .ok_or(Error::Invalid(Message::DefinitionNeedsFlags))?;
    let none = Map::new();
    let evaluators = body.definition["$evaluators"].as_object().unwrap_or(&none);
    let limited = limits::is_limited(tx, project).await?;
    if limited && flags.len() as i64 > Limit::Flags.max() {
        return Err(limits::reached(Limit::Flags.max()));
    }
    let mut budget = if limited { limits::EXPANDED_BYTES } else { MAX_EXPANDED_BYTES };
    // Every flag gets a copy for each of them.
    let environments: BTreeSet<&String> = body.environments.iter().collect();
    let known = tx.environment_keys().await?;
    if let Some(unknown) = environments.iter().find(|e| !known.contains(e)) {
        return Err(Error::NotFound(Message::EnvironmentNotFound {
            environment: unknown.as_str().into(),
        }));
    }
    let mut imported = Vec::new();
    let mut created = Vec::new();
    let (shared, mut ignored) = shared_metadata(&body.definition, with_metadata);
    let mut size = 0;
    for (key, flag) in flags {
        let read = read_flagd(flag, evaluators, &mut budget, &shared, with_metadata)
            .map_err(|problem| invalid(key, problem))?;
        ignored.extend(read.ignored.into_iter().map(|name| (key.clone(), name)));
        size += json!(read.metadata).to_string().len();
        if with_metadata && size > MAX_IMPORTED_METADATA {
            let (size, limit) = (size.to_string().into(), MAX_IMPORTED_METADATA.to_string().into());
            return Err(Error::Invalid(Message::DefinitionTooLarge { size, limit }));
        }
        let new = NewFlag {
            key: key.clone(),
            flag_type: read.flag_type,
            kind: FlagKind::Release,
            description: "Imported from flagd".into(),
            owner: String::new(),
            tags: vec![],
            variants: read.variants,
            metadata: read.metadata,
            client_visible: false,
        };
        let configs = environments.iter().map(|e| (e.to_string(), read.config.clone())).collect();
        created.push((new, configs));
        imported.push(key);
    }
    create_flags(tx, actor, project, created, Approval::Missing).await?;
    let ignored: Vec<Value> =
        ignored.iter().map(|(flag, name)| json!({ "flag": flag, "name": name })).collect();
    Ok(json!({ "imported": imported, "ignored_metadata": ignored }))
}

#[derive(Serialize)]
pub struct UsedSegment {
    #[serde(flatten)]
    segment: SegmentRecord,
    /// Keys of flags.
    used_by: BTreeSet<String>,
}

pub async fn segments(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<UsedSegment>>> {
    principal.require_view(&project)?;
    let segments = app.db.segments(&project).await?;
    let mut flags: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (segment, flag, environment) in app.db.segment_uses(&project).await? {
        if !principal.sees(&project, &environment) {
            continue;
        }
        flags.entry(segment).or_default().insert(flag);
    }
    let segments = segments.into_iter().map(|segment| {
        let used_by = flags.remove(&segment.key).unwrap_or_default();
        UsedSegment { segment, used_by }
    });
    Ok(Json(segments.collect()))
}

pub async fn save_segment(
    State(app): State<App>,
    principal: Principal,
    Path((project, key)): Path<(String, String)>,
    Query(query): Query<Version>,
    Body(segment): Body<Segment>,
) -> Result<StatusCode> {
    if segment.key != key {
        return Err(Error::Invalid(Message::KeysDiffer));
    }
    let change = Change::Segment { segment, version: query.version };
    direct(&app, &principal, &project, change).await
}

pub async fn delete_segment(
    State(app): State<App>,
    principal: Principal,
    Path((project, segment)): Path<(String, String)>,
) -> Result<StatusCode> {
    direct(&app, &principal, &project, Change::DeleteSegment { segment }).await
}

pub async fn change_requests(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<ChangeRequestRecord>>> {
    principal.require_view(&project)?;
    let mut requests = app.db.change_requests(&project).await?;
    requests.retain(|request| super::reaches(&principal, &project, request.change.get()));
    Ok(Json(requests))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    title: String,
    /// Applied together, or not at all.
    changes: Vec<Change>,
    /// When to apply them after the approval, as in RFC 3339. Without it, at once.
    #[serde(default)]
    apply_at: Option<String>,
}

pub async fn propose(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<Proposal>,
) -> Result<Response> {
    if body.title.trim().is_empty() || body.changes.is_empty() {
        return Err(Error::Invalid(Message::ProposalIncomplete));
    }
    for change in &body.changes {
        principal.require(Role::Editor, Some(&project), scope(change))?;
    }
    without_guards(&body.changes)?;
    if principal.person.is_none() {
        return Err(Error::Forbidden(Message::PersonUnknown));
    }
    let apply_in_seconds = match &body.apply_at {
        Some(at) => Some(super::schedules::seconds_until(&app, at)?),
        None => None,
    };
    // A trial run reports mistakes to the author instead of the reviewer.
    let mut trial = app.db.begin().await?;
    execute(&mut *trial, &principal.name, &project, body.changes.clone(), Approval::Given).await?;
    trial.rollback().await?;

    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    for change in &body.changes {
        principal.recheck(&mut *tx, Role::Editor, Some(&project), scope(change)).await?;
    }
    let urgent = turns_off(&mut *tx, &project, &body.changes).await?
        && any_is_on(&mut *tx, &project, &body.changes).await?;
    let id = Uuid::new_v4();
    let request = NewRequest {
        id,
        project: &project,
        title: body.title.trim(),
        changes: &body.changes,
        author_id: &principal.id,
        person: principal.person.as_deref(),
        author: &principal.name,
        apply_in_seconds,
        series: None,
    };
    tx.insert_request(&request).await?;
    let limit = if urgent { Limit::UrgentChangeRequests } else { Limit::ChangeRequests };
    limits::in_project(&mut *tx, &project, limit).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.create",
        project: Some(&project),
        target: body.title.trim(),
        after: Some(serde_json::to_value(&body.changes)?),
        urgent,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Review {
    #[serde(default)]
    comment: String,
}

async fn find_request(tx: &mut dyn Transaction, project: &str, id: Uuid) -> Result<OpenRequest> {
    let request = tx.open_request(project, id).await?;
    request.ok_or(Error::Conflict(Message::RequestNotOpen))
}

/// Like `find_request`. A proposal for an environment that the caller cannot see is answered
/// like one that is not there, except to its author, who may withdraw it.
async fn visible_request(
    tx: &mut dyn Transaction,
    principal: &Principal,
    project: &str,
    id: Uuid,
) -> Result<OpenRequest> {
    let request = find_request(tx, project, id).await?;
    let seen = |change| scope(change).is_none_or(|e| principal.sees(project, e));
    if request.author_id != principal.id && !request.changes.iter().all(seen) {
        return Err(Error::Conflict(Message::RequestNotOpen));
    }
    Ok(request)
}

/// The person who made a proposal, with whatever.
fn proposer(request: &OpenRequest) -> Option<&str> {
    person_of(&request.author_id, request.person.as_deref())
}

pub(super) fn person_of<'a>(author_id: &'a str, person: Option<&'a str>) -> Option<&'a str> {
    person.or_else(|| Some(author_id).filter(|id| id.starts_with("user:")))
}

pub async fn approve(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
    Body(review): Body<Review>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    let request = visible_request(&mut *tx, &principal, &project, id).await?;
    // The steps of a rollout are approved together.
    let mut requests = vec![(id, request)];
    if let Some(series) = requests[0].1.series {
        for other in tx.open_in_series(&project, series, id).await? {
            requests.push((other, find_request(&mut *tx, &project, other).await?));
        }
    }
    for (id, request) in requests {
        approve_one(&mut *tx, &principal, &project, id, request, &review).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn approve_one(
    tx: &mut dyn Transaction,
    principal: &Principal,
    project: &str,
    id: Uuid,
    request: OpenRequest,
    review: &Review,
) -> Result<()> {
    match (proposer(&request), &principal.person) {
        (Some(proposer), Some(person)) if proposer != person => {}
        (Some(_), Some(_)) => return Err(Error::Forbidden(Message::SecondPersonRequired)),
        _ => return Err(Error::Forbidden(Message::PersonUnknown)),
    }
    for change in &request.changes {
        principal.require(Role::Approver, Some(project), scope(change))?;
        principal.recheck(tx, Role::Approver, Some(project), scope(change)).await?;
    }
    tx.resolve_request(id, "applied", &principal.name, &review.comment).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.approve",
        project: Some(project),
        target: &request.title,
        ..Default::default()
    };
    audit(tx, entry).await?;
    match request.apply_in_seconds {
        // It waits for its time, and is applied as approved by then.
        Some(seconds) => {
            let new = NewSchedule {
                id,
                project,
                title: &request.title,
                changes: &request.changes,
                // Past times keep their order and distance: see `keep_distance` of the scheduler.
                due_in_seconds: seconds,
                series: request.series,
                approved: true,
                author_id: &request.author_id,
                person: request.person.as_deref(),
                author: &request.author,
            };
            tx.insert_schedule(&new).await?;
            limits::in_project(tx, project, Limit::Schedules).await
        }
        None => execute(tx, &principal.name, project, request.changes, Approval::Given).await,
    }
}

pub async fn reject(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
    Body(review): Body<Review>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    let request = visible_request(&mut *tx, &principal, &project, id).await?;
    // A rollout is decided as a whole.
    let mut requests = vec![(id, request)];
    if let Some(series) = requests[0].1.series {
        for other in tx.open_in_series(&project, series, id).await? {
            requests.push((other, find_request(&mut *tx, &project, other).await?));
        }
    }
    for (id, request) in requests {
        reject_one(&mut *tx, &principal, &project, id, request, &review).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reject_one(
    tx: &mut dyn Transaction,
    principal: &Principal,
    project: &str,
    id: Uuid,
    request: OpenRequest,
    review: &Review,
) -> Result<()> {
    let status = if request.author_id == principal.id {
        "cancelled"
    } else if proposer(&request) == Some(&principal.id) {
        // It was their token, and they may have a smaller role by now.
        for change in &request.changes {
            principal.require(Role::Editor, Some(project), scope(change))?;
            principal.recheck(tx, Role::Editor, Some(project), scope(change)).await?;
        }
        "cancelled"
    } else {
        for change in &request.changes {
            principal.require(Role::Approver, Some(project), scope(change))?;
            principal.recheck(tx, Role::Approver, Some(project), scope(change)).await?;
        }
        "rejected"
    };
    tx.resolve_request(id, status, &principal.name, &review.comment).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.reject",
        project: Some(project),
        target: &request.title,
        ..Default::default()
    };
    audit(tx, entry).await
}
