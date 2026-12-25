use std::collections::{BTreeMap, BTreeSet};

use crate::db::Json as Jsonb;
use crate::db::{self, Tx};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_engine::{FlagSet, MAX_DEFINITION_BYTES, MAX_EXPANDED_BYTES};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Body, created, raw_json};
use crate::App;
use crate::auth::{Principal, Role};
use crate::change::{
    Approval, AuditEntry, any_is_on, audit, compiled, create_flag, create_flags, current_config,
    execute, lock_project, turns_off,
};
use crate::compile::validate_metadata;
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::{
    Change, FlagConfig, FlagKind, FlagType, FlagUpdate, NewFlag, Operator, Segment, Serve,
};

#[derive(Deserialize)]
pub struct Version {
    /// Version that the edit is based on.
    version: i64,
}

pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let mut flags: Vec<Value> = db::query_as(
        "select f.*, (select max(day) from usage u where u.project = f.project and u.flag = f.key)
             as last_evaluated
         from flags f where project = $1 order by f.key",
    )
    .bind(&project)
    .fetch_all(&app.db)
    .await?;
    let configs: Vec<(String, String, Option<Value>, i64)> = db::query_as(
        "select flag, environment, config -> 'enabled', version from flag_configs
         where project = $1",
    )
    .bind(&project)
    .fetch_all(&app.db)
    .await?;
    let mut environments: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (flag, environment, enabled, version) in configs {
        let config = json!({ "enabled": enabled, "version": version });
        environments.entry(flag).or_default().insert(environment, config);
    }
    for flag in &mut flags {
        let key = flag["key"].as_str().unwrap_or_default();
        flag["environments"] = environments.remove(key).unwrap_or_default().into();
    }
    Ok(Json(flags.into()))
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
    create_flag(&mut tx, &principal.name, &project, flag, vec![], Approval::Missing).await?;
    tx.commit().await?;
    Ok(created(json!({ "key": key })))
}

pub async fn read(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag)): Path<(String, String)>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let row: Option<Value> = db::query_as("select * from flags where project = $1 and key = $2")
        .bind(&project)
        .bind(&flag)
        .fetch_optional(&app.db)
        .await?;
    let mut out =
        row.ok_or_else(|| Error::NotFound(Message::FlagNotFound { flag: (&flag).into() }))?;
    let environments: Vec<String> =
        db::query_scalar("select key from environments order by position, key")
            .fetch_all(&app.db)
            .await?;
    let mut tx = app.db.begin().await?;
    let mut configs = Map::new();
    for environment in environments {
        let (config, version) = current_config(&mut tx, &project, &flag, &environment).await?;
        configs.insert(environment, json!({ "config": config, "version": version }));
    }
    out["environments"] = configs.into();
    Ok(Json(out))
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
fn scope(change: &Change) -> Option<&str> {
    match change {
        Change::FlagConfig { environment, .. } => Some(environment),
        _ => None,
    }
}

async fn direct(
    app: &App,
    principal: &Principal,
    project: &str,
    change: Change,
) -> Result<StatusCode> {
    principal.require(Role::Editor, Some(project), scope(&change))?;
    let mut tx = app.db.begin().await?;
    execute(&mut tx, &principal.name, project, vec![change], Approval::Missing).await?;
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
    lock_project(&mut tx, &project).await?;
    let (mut config, version) = current_config(&mut tx, &project, &flag, &environment).await?;
    if config.enabled {
        config.enabled = false;
        let change = Change::FlagConfig { flag, environment, config, version };
        execute(&mut tx, &principal.name, &project, vec![change], Approval::Given).await?;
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
    lock_project(&mut tx, &project).await?;
    let before: Option<Value> =
        db::query_as("select * from flags where project = $1 and key = $2 and archived for update")
            .bind(&project)
            .bind(&flag)
            .fetch_optional(&mut tx)
            .await?;
    let before = before.ok_or(Error::Conflict(Message::FlagNotArchived))?;
    db::query("delete from flags where project = $1 and key = $2")
        .bind(&project)
        .bind(&flag)
        .execute(&mut tx)
        .await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "flag.delete",
        project: Some(&project),
        target: &flag,
        before: Some(before),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn usage(
    State(app): State<App>,
    principal: Principal,
    Path((project, flag)): Path<(String, String)>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let rows: Vec<Value> = db::query_as(
        "select environment, variant, day, count from usage
         where project = $1 and flag = $2 and day > current_date - 30 order by day, variant",
    )
    .bind(project)
    .bind(flag)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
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
    principal.require_view(&project)?;
    let content = compiled(&app.db, &project, &trial.environment).await?;
    let flags =
        FlagSet::parse(&content.flag_configuration).map_err(|e| Error::Internal(e.to_string()))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let context = Value::Object(trial.context);
    let e = flags.evaluate(&trial.flag, &context, now).map_err(|e| Error::Invalid(e.into()))?;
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
    tx.savepoint().await?;
    let mut result = import_flags(&mut tx, &principal.name, &project, &body, true).await;
    if matches!(&result, Err(Error::Invalid(message)) if message.is_too_large()) {
        // Metadata must not stop the import.
        tx.undo().await?;
        result = import_flags(&mut tx, &principal.name, &project, &body, false).await;
    }
    let out = result?;
    tx.commit().await?;
    Ok(created(out))
}

/// Bytes in all flags of an import. Metadata of disabled flags are not in a
/// snapshot, but would be in the way when somebody switches the flags on.
const MAX_IMPORTED_METADATA: usize = MAX_DEFINITION_BYTES / 4;

async fn import_flags(
    tx: &mut Tx,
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
    let known: Vec<String> =
        db::query_scalar("select key from environments").fetch_all(&mut *tx).await?;
    if let Some(unknown) = environments.iter().find(|e| !known.contains(e)) {
        return Err(Error::NotFound(Message::EnvironmentNotFound {
            environment: unknown.as_str().into(),
        }));
    }
    let mut imported = Vec::new();
    let mut created = Vec::new();
    let mut ignored = BTreeSet::new();
    let usable = |name: &String, value: &Value| {
        with_metadata && validate_metadata(&[(name.clone(), value.clone())].into()).is_ok()
    };
    // The edge adds the name of the project itself.
    let metadata_of = |object: &Value| {
        let mut metadata = object["metadata"].as_object().cloned().unwrap_or_default();
        metadata.remove("flagSetId");
        metadata
    };
    // Metadata of the whole document applies to every flag in it.
    let mut shared = metadata_of(&body.definition);
    shared.retain(|name, value| {
        let keep = usable(name, value);
        if !keep {
            ignored.insert(("*", name.clone()));
        }
        keep
    });
    let mut size = 0;
    for (key, flag) in flags {
        let variants: BTreeMap<String, Value> = serde_json::from_value(flag["variants"].clone())
            .map_err(|e| invalid(key, Message::InvalidJson { detail: e.to_string().into() }))?;
        let flag_type = variants.values().next().and_then(FlagType::of);
        let flag_type = flag_type.ok_or_else(|| invalid(key, Message::UnknownVariantType))?;
        let targeting =
            flag.get("targeting").filter(|t| t.as_object().is_some_and(|t| !t.is_empty()));
        let custom = targeting
            .map(|t| biatec_engine::inline_references(t, evaluators, &mut budget))
            .transpose()
            .map_err(|e| invalid(key, e.into()))?;
        // The metadata of the flag itself wins.
        let own = metadata_of(flag);
        let inherited = shared.clone().into_iter().filter(|(name, _)| !own.contains_key(name));
        let mut metadata = BTreeMap::new();
        for (name, value) in own.clone().into_iter().chain(inherited) {
            metadata.insert(name.clone(), value.clone());
            // Alone, or together with the others.
            if !usable(&name, &value) || validate_metadata(&metadata).is_err() {
                metadata.remove(&name);
                ignored.insert((key, name));
            }
        }
        size += json!(metadata).to_string().len();
        if with_metadata && size > MAX_IMPORTED_METADATA {
            let (size, limit) = (size.to_string().into(), MAX_IMPORTED_METADATA.to_string().into());
            return Err(Error::Invalid(Message::DefinitionTooLarge { size, limit }));
        }
        let config = FlagConfig {
            enabled: flag["state"] == "ENABLED",
            off_variant: None,
            rules: vec![],
            fallthrough: Serve::Variant {
                variant: flag["defaultVariant"].as_str().map(str::to_owned),
            },
            custom,
        };
        let new = NewFlag {
            key: key.clone(),
            flag_type,
            kind: FlagKind::Release,
            description: "Imported from flagd".into(),
            owner: String::new(),
            tags: vec![],
            variants,
            metadata,
            client_visible: false,
        };
        let configs = environments.iter().map(|e| (e.to_string(), config.clone())).collect();
        created.push((new, configs));
        imported.push(key);
    }
    create_flags(tx, actor, project, created, Approval::Missing).await?;
    let ignored: Vec<Value> =
        ignored.iter().map(|(flag, name)| json!({ "flag": flag, "name": name })).collect();
    Ok(json!({ "imported": imported, "ignored_metadata": ignored }))
}

pub async fn segments(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let mut segments: Vec<Value> =
        db::query_as("select * from segments where project = $1 order by key")
            .bind(&project)
            .fetch_all(&app.db)
            .await?;
    let configs: Vec<(String, Jsonb<FlagConfig>)> = db::query_as(
        "select flag, config from flag_configs
         where project = $1 and config::text like '%in_segment%' order by flag",
    )
    .bind(&project)
    .fetch_all(&app.db)
    .await?;
    let mut users: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (flag, config) in &configs {
        for condition in config.0.rules.iter().flat_map(|rule| &rule.when.conditions) {
            if matches!(condition.operator, Operator::InSegment | Operator::NotInSegment) {
                for segment in condition.values.iter().filter_map(Value::as_str) {
                    users.entry(segment).or_default().insert(flag);
                }
            }
        }
    }
    for segment in &mut segments {
        let key = segment["key"].as_str().unwrap_or_default();
        segment["used_by"] = json!(users.get(key).cloned().unwrap_or_default());
    }
    Ok(Json(segments.into()))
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
) -> Result<Response> {
    principal.require_view(&project)?;
    // All that can be open at the same time, and as many others as fit.
    let list = db::query_as(
        "select id, project, title, change, status, author_id, author, reviewer, comment,
             created_at, resolved_at
         from (select *, sum(octet_length(change::text))
                      over (order by status = 'open' desc, created_at desc, id) as bytes
               from (select * from change_requests where project = $1
                     order by status = 'open' desc, created_at desc limit 200) r) t
         where bytes <= 8388608 or status = 'open' order by created_at desc",
    )
    .bind(project)
    .fetch_all(&app.db)
    .await?;
    Ok(raw_json(&list))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    title: String,
    /// Applied together, or not at all.
    changes: Vec<Change>,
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
    // A trial run reports mistakes to the author instead of the reviewer.
    let mut trial = app.db.begin().await?;
    execute(&mut trial, &principal.name, &project, body.changes.clone(), Approval::Given).await?;
    trial.rollback().await?;

    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    let urgent = turns_off(&mut tx, &project, &body.changes).await?
        && any_is_on(&mut tx, &project, &body.changes).await?;
    let id = Uuid::new_v4();
    db::query(
        "insert into change_requests (id, project, title, change, author_id, author)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(&project)
    .bind(body.title.trim())
    .bind(Jsonb(&body.changes))
    .bind(&principal.id)
    .bind(&principal.name)
    .execute(&mut tx)
    .await?;
    let limit = if urgent { Limit::UrgentChangeRequests } else { Limit::ChangeRequests };
    limits::in_project(&mut tx, &project, limit).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.create",
        project: Some(&project),
        target: body.title.trim(),
        after: Some(serde_json::to_value(&body.changes)?),
        urgent,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Review {
    #[serde(default)]
    comment: String,
}

type OpenRequest = (String, String, Jsonb<Vec<Change>>);

const OPEN_REQUEST: &str = "select author_id, title, change from change_requests
    where project = $1 and id = $2 and status = 'open' for update";

fn not_open(row: Option<OpenRequest>) -> Result<OpenRequest> {
    row.ok_or(Error::Conflict(Message::RequestNotOpen))
}

pub async fn approve(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
    Body(review): Body<Review>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    let row = db::query_as(OPEN_REQUEST).bind(&project).bind(id).fetch_optional(&mut tx);
    let (author, title, changes) = not_open(row.await?)?;
    if author == principal.id {
        return Err(Error::Forbidden(Message::SecondPersonRequired));
    }
    for change in &changes.0 {
        principal.require(Role::Approver, Some(&project), scope(change))?;
    }
    resolve(&mut tx, id, "applied", &principal, &review.comment).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.approve",
        project: Some(&project),
        target: &title,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    execute(&mut tx, &principal.name, &project, changes.0, Approval::Given).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn reject(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
    Body(review): Body<Review>,
) -> Result<StatusCode> {
    principal.require_view(&project)?;
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    let row = db::query_as(OPEN_REQUEST).bind(&project).bind(id).fetch_optional(&mut tx);
    let (author, title, changes) = not_open(row.await?)?;
    let status = if author == principal.id {
        "cancelled"
    } else {
        for change in &changes.0 {
            principal.require(Role::Approver, Some(&project), scope(change))?;
        }
        "rejected"
    };
    resolve(&mut tx, id, status, &principal, &review.comment).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.reject",
        project: Some(&project),
        target: &title,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn resolve(
    tx: &mut Tx,
    id: Uuid,
    status: &str,
    reviewer: &Principal,
    comment: &str,
) -> Result<()> {
    db::query(
        "update change_requests set status = $2, reviewer = $3, comment = $4, resolved_at = now()
         where id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(&reviewer.name)
    .bind(comment)
    .execute(tx)
    .await?;
    Ok(())
}
