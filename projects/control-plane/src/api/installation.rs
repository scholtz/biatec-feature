use std::collections::BTreeMap;

use crate::db::{self, Tx};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_engine::FlagSet;
use biatec_proto::sha256;
use biatec_proto::sync::SnapshotContent;
use prost::Message as _;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Body, created, raw_json};
use crate::App;
use crate::auth::{Principal, Role, hint, secret};
use crate::change::{AuditEntry, audit, notify};
use crate::error::{Error, Result};
use crate::limits;
use crate::messages::Message;
use crate::model::valid_key;
use crate::setup::{OWN_PROJECT, republish_projects};

/// Everybody uses the same environments, but organizations decide whether the
/// protected ones need a second person: `needs_approval` tells the result.
pub async fn environments(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    // Everybody with an account at GitHub can sign in, but that gives no rights.
    if principal.grants.is_empty() {
        return Ok(Json(json!([])));
    }
    let rows: Vec<Value> = db::query_as(
        "select e.key, e.name, e.protected, e.position, e.created_at,
             e.protected and o.approvals as needs_approval
         from environments e, organizations o where o.key = $1 order by e.position, e.key",
    )
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewEnvironment {
    key: String,
    name: String,
    /// Changes need the approval of a second person.
    #[serde(default)]
    protected: bool,
    #[serde(default)]
    position: i32,
}

async fn lock_environment(tx: &mut Tx, key: &str) -> Result<Value> {
    let row = db::query_as(
        "select key, name, protected, position, created_at from environments
         where key = $1 for update",
    );
    Ok(row.bind(key).fetch_one(tx).await?)
}

pub async fn create_environment(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewEnvironment>,
) -> Result<Response> {
    principal.require_operator()?;
    if !valid_key(&body.key) {
        return Err(Error::Invalid(Message::InvalidKey));
    }
    let mut tx = app.db.begin().await?;
    db::query("insert into environments (key, name, protected, position) values ($1, $2, $3, $4)")
        .bind(&body.key)
        .bind(&body.name)
        .bind(body.protected)
        .bind(body.position)
        .execute(&mut tx)
        .await?;
    let row = lock_environment(&mut tx, &body.key).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "environment.create",
        environment: Some(&body.key),
        target: &body.key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    // One by one, so that no organization waits for the projects of the others. It can
    // take longer than the caller waits.
    let db = app.db.clone();
    tokio::spawn(async move { republish_projects(&db).await });
    Ok(created(row))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentUpdate {
    name: Option<String>,
    protected: Option<bool>,
    position: Option<i32>,
}

pub async fn update_environment(
    State(app): State<App>,
    principal: Principal,
    Path(key): Path<String>,
    Body(body): Body<EnvironmentUpdate>,
) -> Result<Json<Value>> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    let before = lock_environment(&mut tx, &key).await?;
    db::query(
        "update environments set name = coalesce($2, name), protected = coalesce($3, protected),
             position = coalesce($4, position)
         where key = $1",
    )
    .bind(&key)
    .bind(body.name)
    .bind(body.protected)
    .bind(body.position)
    .execute(&mut tx)
    .await?;
    let after = lock_environment(&mut tx, &key).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "environment.update",
        environment: Some(&key),
        target: &key,
        before: Some(before),
        after: Some(after.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(Json(after))
}

pub async fn delete_environment(
    State(app): State<App>,
    principal: Principal,
    Path(key): Path<String>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    let before = lock_environment(&mut tx, &key).await?;
    if before["protected"] == true {
        return Err(Error::Conflict(Message::EnvironmentProtected));
    }
    db::query("delete from environments where key = $1").bind(&key).execute(&mut tx).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "environment.delete",
        environment: Some(&key),
        target: &key,
        before: Some(before),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    notify(&mut tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn edges(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    if !principal.works_for_operator() {
        return Ok(Json(json!([])));
    }
    // Edges know the projects of all organizations. Only an administrator sees
    // more than their own ones.
    let everything = principal.can(Role::Admin, None, None);
    let visible = |project: &str| {
        let own = principal.projects.iter().any(|p| p == project);
        everything || own && principal.require_view(project).is_ok()
    };
    let mut edges: Vec<Value> = db::query_as(
        "select environment, instance_id, version, seen_at, last_error, revisions,
             seen_at > now() - interval '30 seconds' as online
         from edges where seen_at > now() - interval '1 day' order by environment, instance_id",
    )
    .fetch_all(&app.db)
    .await?;
    let published: Vec<(String, String, i64)> = db::query_as(
        "select environment, project, max(revision) from snapshots group by environment, project",
    )
    .fetch_all(&app.db)
    .await?;
    let mut expected: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (environment, project, revision) in published {
        if visible(&project) {
            expected.entry(environment).or_default().insert(project, revision.into());
        }
    }
    for edge in &mut edges {
        if !everything {
            edge["last_error"] = "".into();
        }
        if let Some(revisions) = edge["revisions"].as_object_mut() {
            revisions.retain(|project, _| visible(project));
        }
        let environment = edge["environment"].as_str().unwrap_or_default();
        edge["expected"] = expected.get(environment).cloned().unwrap_or_default().into();
    }
    Ok(Json(edges.into()))
}

/// The key is public. It should still reach edges in another way than through the
/// control plane, because otherwise whoever controls that could exchange both.
pub async fn signing_key(State(app): State<App>, _principal: Principal) -> Json<Value> {
    Json(app.hub.signer().map_or(Value::Null, |signer| {
        let key = signer.public_key();
        json!({ "algorithm": "falcon-det1024", "id": key.id(), "public_key": key.to_string() })
    }))
}

pub async fn edge_keys(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require_operator()?;
    let rows: Vec<Value> =
        db::query_as("select id, environment, name, hint, created_by, created_at from edge_keys order by created_at").fetch_all(&app.db).await?;
    Ok(Json(rows.into()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewEdgeKey {
    environment: String,
    name: String,
}

pub async fn create_edge_key(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewEdgeKey>,
) -> Result<Response> {
    principal.require_operator()?;
    let key = secret("bfe_");
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, None).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    let id = Uuid::new_v4();
    db::query(
        "insert into edge_keys (id, environment, name, hash, hint, created_by)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(&body.environment)
    .bind(&body.name)
    .bind(sha256(&key))
    .bind(hint(&key))
    .bind(&principal.name)
    .execute(&mut tx)
    .await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "edge_key.create",
        environment: Some(&body.environment),
        target: &body.name,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    notify(&mut tx).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id, "key": key })))
}

pub async fn delete_edge_key(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    let (environment, name): (String, String) =
        db::query_as("select environment, name from edge_keys where id = $1 for update")
            .bind(id)
            .fetch_one(&mut tx)
            .await?;
    db::query("delete from edge_keys where id = $1").bind(id).execute(&mut tx).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "edge_key.revoke",
        environment: Some(&environment),
        target: &name,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    notify(&mut tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct AuditQuery {
    project: Option<String>,
    target: Option<String>,
    environment: Option<String>,
    before: Option<i64>,
    limit: Option<i64>,
}

pub async fn audit_log(
    State(app): State<App>,
    principal: Principal,
    Query(query): Query<AuditQuery>,
) -> Result<Response> {
    match &query.project {
        // An administrator can also look for a project that was deleted.
        Some(project) if !principal.can(Role::Admin, None, None) => {
            principal.require_view(project)?
        }
        // Without a filter the log shows access changes of everybody.
        _ => principal.require(Role::Admin, None, None)?,
    }
    // A page ends early when its entries are large.
    let page = db::query_as(
        "select id, at, actor, action, project, environment, target, before, after, organization
         from (select *, row_number() over (order by id desc) as number,
                   sum(coalesce(octet_length(before::text), 0)
                       + coalesce(octet_length(after::text), 0)) over (order by id desc) as bytes
               from (select * from audit
                     where organization = $6 and ($1::text is null or project = $1)
                       and ($2::text is null or target = $2)
                       and ($3::text is null or environment = $3)
                       and ($4::bigint is null or id < $4)
                     order by id desc limit $5) a) t
         where number = 1 or bytes <= 4194304 order by id desc",
    )
    .bind(query.project)
    .bind(query.target)
    .bind(query.environment)
    .bind(query.before)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    Ok(raw_json(&page))
}

/// The product uses its own flags through the regular OpenFeature protocol.
/// Without a snapshot the GUI falls back to the defaults in its code.
pub async fn own_flags(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<Value>,
) -> Result<Json<Value>> {
    let mut context = body["context"].as_object().cloned().unwrap_or_default();
    context.insert("targetingKey".into(), principal.id.into());
    context.insert("user".into(), principal.name.into());
    let context = Value::Object(context);
    let mut flags = Vec::new();
    if let Some(set) = own_flag_set(&app) {
        for key in set.keys() {
            if let Ok(e) = set.evaluate(key, &context, 0) {
                let mut flag = json!({ "key": key, "reason": e.reason.as_str() });
                if let (Some(value), Some(variant)) = (e.value, e.variant) {
                    flag["value"] = value.clone();
                    flag["variant"] = variant.into();
                }
                flags.push(flag);
            }
        }
    }
    Ok(Json(json!({ "flags": flags })))
}

fn own_flag_set(app: &App) -> Option<FlagSet> {
    let snapshot = app.hub.snapshot(&app.self_environment, OWN_PROJECT)?;
    let content = SnapshotContent::decode(snapshot.content.as_slice()).ok()?;
    FlagSet::load(&content.flag_configuration).ok()
}

/// Server side check of one of this product's own boolean flags.
pub fn own_flag(app: &App, key: &str, default: bool) -> bool {
    let context = json!({});
    own_flag_set(app)
        .and_then(|set| set.evaluate(key, &context, 0).ok()?.value?.as_bool())
        .unwrap_or(default)
}
