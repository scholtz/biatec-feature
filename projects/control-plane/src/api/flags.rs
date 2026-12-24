use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_engine::{FlagSet, MAX_DEFINITION_BYTES};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::types::Json as Jsonb;
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{Principal, Role};
use crate::change::{
    Approval, AuditEntry, audit, compiled, create_flag, current_config, execute, lock_project,
};
use crate::compile::validate_metadata;
use crate::error::{Error, Result};
use crate::messages::Message;
use crate::model::{Change, FlagConfig, FlagKind, FlagType, FlagUpdate, NewFlag, Segment, Serve};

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
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(to_jsonb(f) || jsonb_build_object(
                 'environments', (
                     select coalesce(jsonb_object_agg(c.environment, jsonb_build_object(
                         'enabled', c.config -> 'enabled', 'version', c.version)), '{}')
                     from flag_configs c where c.project = f.project and c.flag = f.key),
                 'last_evaluated', (select max(day) from usage u
                                    where u.project = f.project and u.flag = f.key))
                 order by f.key), '[]')
             from flags f where project = $1",
        )
        .bind(project)
        .fetch_one(&app.db)
        .await?,
    ))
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
    let row: Option<Value> =
        sqlx::query_scalar("select to_jsonb(f) from flags f where project = $1 and key = $2")
            .bind(&project)
            .bind(&flag)
            .fetch_optional(&app.db)
            .await?;
    let mut out =
        row.ok_or_else(|| Error::NotFound(Message::FlagNotFound { flag: (&flag).into() }))?;
    let environments: Vec<String> =
        sqlx::query_scalar("select key from environments order by position, key")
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
    let before: Option<Value> = sqlx::query_scalar(
        "delete from flags f where project = $1 and key = $2 and archived returning to_jsonb(f)",
    )
    .bind(&project)
    .bind(&flag)
    .fetch_optional(&mut *tx)
    .await?;
    let before = before.ok_or(Error::Conflict(Message::FlagNotArchived))?;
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
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(jsonb_build_object('environment', environment,
                 'variant', variant, 'day', day, 'count', count) order by day, variant), '[]')
             from usage where project = $1 and flag = $2 and day > current_date - 30",
        )
        .bind(project)
        .bind(flag)
        .fetch_one(&app.db)
        .await?,
    ))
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

/// Bytes in all flags together, for the metadata of the document and again for
/// that of the flags. A quarter of a snapshot, or less if there is less space.
const MAX_IMPORTED_METADATA: usize = MAX_DEFINITION_BYTES / 4;

pub async fn import_flagd(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<FlagdImport>,
) -> Result<Response> {
    principal.require(Role::Editor, Some(&project), None)?;
    let invalid = |key: &str, problem: Message| {
        Error::Invalid(Message::InFlag { flag: key.into(), problem: problem.into() })
    };
    let flags = body.definition["flags"]
        .as_object()
        .ok_or(Error::Invalid(Message::DefinitionNeedsFlags))?;
    let none = Map::new();
    let evaluators = body.definition["$evaluators"].as_object().unwrap_or(&none);
    let mut tx = app.db.begin().await?;
    let mut imported = Vec::new();
    let mut ignored = Vec::new();
    // Metadata of the whole document applies to every flag in it. A lot of it
    // in many flags would not fit into a snapshot.
    let mut shared = body.definition["metadata"].as_object().cloned().unwrap_or_default();
    let used: i64 = sqlx::query_scalar(
        "select coalesce(max(octet_length(content)), 0)::int8 from snapshots where project = $1",
    )
    .bind(&project)
    .fetch_one(&mut *tx)
    .await?;
    let without_metadata = flags.values().map(|flag| {
        let size = |value: &Value| value.to_string().len();
        size(flag).saturating_sub(size(&flag["metadata"]))
    });
    let free = MAX_DEFINITION_BYTES
        .saturating_sub(usize::try_from(used).unwrap_or(usize::MAX))
        .saturating_sub(without_metadata.sum());
    let mut space = MAX_IMPORTED_METADATA.min(free / 2);
    if json!(shared).to_string().len() * flags.len() > space {
        let names = std::mem::take(&mut shared).into_iter().map(|(name, _)| name);
        ignored.extend(names.map(|name| json!({ "flag": "*", "name": name })));
    }
    for (key, flag) in flags {
        let variants: BTreeMap<String, Value> = serde_json::from_value(flag["variants"].clone())
            .map_err(|e| invalid(key, Message::InvalidJson { detail: e.to_string().into() }))?;
        let flag_type = variants.values().next().and_then(FlagType::of);
        let flag_type = flag_type.ok_or_else(|| invalid(key, Message::UnknownVariantType))?;
        let targeting =
            flag.get("targeting").filter(|t| t.as_object().is_some_and(|t| !t.is_empty()));
        let custom = targeting
            .map(|t| biatec_engine::inline_references(t, evaluators))
            .transpose()
            .map_err(|e| invalid(key, e.into()))?;
        // What applications cannot get, or is too much, does not stop the import.
        let mut metadata = BTreeMap::new();
        let own = flag["metadata"].as_object().unwrap_or(&none);
        let inherited = shared.iter().filter(|(name, _)| !own.contains_key(*name));
        // The edge adds the name of the project itself.
        for (name, value) in own.iter().chain(inherited).filter(|(n, _)| *n != "flagSetId") {
            let size =
                if own.contains_key(name) { value.to_string().len() + name.len() } else { 0 };
            metadata.insert(name.clone(), value.clone());
            if size > space || validate_metadata(&metadata).is_err() {
                metadata.remove(name);
                ignored.push(json!({ "flag": key, "name": name }));
            } else {
                space -= size;
            }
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
        let configs = body.environments.iter().map(|e| (e.clone(), config.clone())).collect();
        create_flag(&mut tx, &principal.name, &project, new, configs, Approval::Missing).await?;
        imported.push(key);
    }
    let out = json!({ "imported": imported, "ignored_metadata": ignored });
    tx.commit().await?;
    Ok(created(out))
}

pub async fn segments(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(to_jsonb(s) || jsonb_build_object('used_by', (
                 select coalesce(jsonb_agg(distinct c.flag), '[]') from flag_configs c,
                     jsonb_path_query(c.config, '$.rules[*].conditions[*] ?
                         (@.operator == \"in_segment\" || @.operator == \"not_in_segment\")
                         .values[*]') v
                 where c.project = s.project and v #>> '{}' = s.key)) order by key), '[]')
             from segments s where project = $1",
        )
        .bind(project)
        .fetch_one(&app.db)
        .await?,
    ))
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
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(to_jsonb(t) order by created_at desc), '[]') from (
                 select * from change_requests where project = $1
                 order by status = 'open' desc, created_at desc limit 200) t",
        )
        .bind(project)
        .fetch_one(&app.db)
        .await?,
    ))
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
    let id: Uuid = sqlx::query_scalar(
        "insert into change_requests (project, title, change, author_id, author)
         values ($1, $2, $3, $4, $5) returning id",
    )
    .bind(&project)
    .bind(body.title.trim())
    .bind(Jsonb(&body.changes))
    .bind(&principal.id)
    .bind(&principal.name)
    .fetch_one(&mut *tx)
    .await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "change_request.create",
        project: Some(&project),
        target: body.title.trim(),
        after: Some(serde_json::to_value(&body.changes)?),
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
    let row = sqlx::query_as(OPEN_REQUEST).bind(&project).bind(id).fetch_optional(&mut *tx);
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
    let row = sqlx::query_as(OPEN_REQUEST).bind(&project).bind(id).fetch_optional(&mut *tx);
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
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    status: &str,
    reviewer: &Principal,
    comment: &str,
) -> Result<()> {
    sqlx::query(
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
