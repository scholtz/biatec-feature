use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_engine::FlagSet;
use biatec_proto::sha256;
use biatec_proto::sync::SnapshotContent;
use prost::Message as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{OPERATOR, Permission, Principal, Role, hint, secret};
use crate::change::{AuditEntry, audit};
use crate::db::{
    AuditFilter, AuditRecord, EdgeKeyRecord, EdgeRecord, EnvironmentRecord, EnvironmentSummary,
    NewEdgeKey as KeyToInsert, NewEnvironment as EnvironmentToInsert,
};
use crate::error::{Error, Result};
use crate::limits;
use crate::messages::Message;
use crate::model::valid_key;
use crate::setup::{OWN_PROJECT, erase_soon, republish_projects};

/// Everybody uses the same environments, but organizations decide whether the
/// protected ones need a second person: `needs_approval` tells the result.
pub async fn environments(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<EnvironmentSummary>>> {
    // Everybody with an account at GitHub can sign in, but that gives no rights.
    if principal.grants.is_empty() {
        return Ok(Json(vec![]));
    }
    Ok(Json(app.db.environments(&principal.organization).await?))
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
    limits::lock(&mut *tx, OPERATOR, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let environment = EnvironmentToInsert {
        key: &body.key,
        name: &body.name,
        protected: body.protected,
        position: body.position,
    };
    tx.insert_environment(&environment).await?;
    let row = serde_json::to_value(tx.environment(&body.key).await?)?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "environment.create",
        environment: Some(&body.key),
        target: &body.key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    // One by one, so that no organization waits for the projects of the others. It can
    // take longer than the caller waits.
    let db = app.db.clone();
    tokio::spawn(async move { republish_projects(&*db).await });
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
) -> Result<Json<EnvironmentRecord>> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, OPERATOR, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let before = tx.environment(&key).await?;
    tx.update_environment(&key, body.name.as_deref(), body.protected, body.position).await?;
    let after = tx.environment(&key).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "environment.update",
        environment: Some(&key),
        target: &key,
        before: Some(serde_json::to_value(before)?),
        after: Some(serde_json::to_value(&after)?),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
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
    limits::lock(&mut *tx, OPERATOR, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let before = tx.environment(&key).await?;
    if before.protected {
        return Err(Error::Conflict(Message::EnvironmentProtected));
    }
    tx.delete_environment(&key).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "environment.delete",
        environment: Some(&key),
        target: &key,
        before: Some(serde_json::to_value(before)?),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.announce().await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub struct Edge {
    #[serde(flatten)]
    edge: EdgeRecord,
    /// The current revision by project.
    expected: BTreeMap<String, i64>,
}

pub async fn edges(State(app): State<App>, principal: Principal) -> Result<Json<Vec<Edge>>> {
    if !principal.works_for_operator() {
        return Ok(Json(vec![]));
    }
    // Edges know the projects of all organizations. Only an administrator sees
    // more than their own ones.
    let everything = principal.can(Role::Admin, None, None);
    let visible = |project: &str| {
        let own = principal.projects.iter().any(|p| p == project);
        everything || own && principal.require_view(project).is_ok()
    };
    let edges = app.db.edges().await?;
    let mut expected: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    for published in app.db.published().await? {
        if visible(&published.project) {
            let projects = expected.entry(published.environment).or_default();
            projects.insert(published.project, published.revision);
        }
    }
    let edges = edges.into_iter().map(|mut edge| {
        if !everything {
            edge.last_error.clear();
        }
        edge.revisions.retain(|project, _| visible(project));
        let expected = expected.get(&edge.environment).cloned().unwrap_or_default();
        Edge { edge, expected }
    });
    Ok(Json(edges.collect()))
}

/// The key is public. It should still reach edges in another way than through the
/// control plane, because otherwise whoever controls that could exchange both.
pub async fn signing_key(State(app): State<App>, _principal: Principal) -> Json<Value> {
    Json(app.hub.signer().map_or(Value::Null, |signer| {
        let key = signer.public_key();
        json!({ "algorithm": "falcon-det1024", "id": key.id(), "public_key": key.to_string() })
    }))
}

pub async fn edge_keys(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<EdgeKeyRecord>>> {
    principal.require_operator()?;
    Ok(Json(app.db.list_edge_keys().await?))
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
    limits::lock(&mut *tx, &principal.organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let id = Uuid::new_v4();
    let row = KeyToInsert {
        id,
        environment: &body.environment,
        name: &body.name,
        hash: &sha256(&key),
        hint: &hint(&key),
        created_by: &principal.name,
    };
    tx.insert_edge_key(&row).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "edge_key.create",
        environment: Some(&body.environment),
        target: &body.name,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.announce().await?;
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
    limits::lock(&mut *tx, OPERATOR, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let key = tx.edge_key(id).await?;
    tx.delete_edge_key(id).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "edge_key.revoke",
        environment: Some(&key.environment),
        target: &key.name,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.announce().await?;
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
) -> Result<Json<Vec<AuditRecord>>> {
    match &query.project {
        // An administrator can also look for a project that was deleted.
        Some(project) if !principal.permits(Permission::AuditRead, None, None) => {
            principal.require_view(project)?
        }
        // Without a filter the log shows changes of every project.
        _ => principal.require_permission(Permission::AuditRead, None, None)?,
    }
    // Those who read the log of everything have no environment to keep from.
    let limited = match &query.project {
        Some(project)
            if !principal.permits(Permission::AuditRead, None, None)
                && principal.environments_of(project).is_some() =>
        {
            Some(project)
        }
        _ => None,
    };
    if let (Some(project), Some(environment)) = (limited, &query.environment) {
        principal.require(Role::Viewer, Some(project), Some(environment))?;
    }
    let within = limited.and_then(|project| principal.environments_of(project));
    let filter = AuditFilter {
        organization: &principal.organization,
        project: query.project.as_deref(),
        target: query.target.as_deref(),
        environment: query.environment.as_deref(),
        within: within.as_deref(),
        // Who may do what is only for those who manage the members of what is asked for.
        // Who manages all of them also reads about a project that is deleted.
        access: principal.permits(Permission::MembersManage, None, None)
            || principal.permits(
                Permission::MembersManage,
                query.project.as_deref(),
                query.environment.as_deref(),
            ),
        before: query.before,
        limit: query.limit.unwrap_or(50).clamp(1, 200),
    };
    let mut entries = app.db.audit(&filter).await?;
    // A proposal and a schedule have no environment of their own, but their changes have.
    if let Some(project) = limited {
        for entry in &mut entries {
            // Why a scheduled change failed can name what is in any environment.
            if entry.action == "schedule.fail" {
                entry.after = None;
                continue;
            }
            let listed = matches!(&*entry.action, "change_request.create" | "schedule.create");
            let after = entry.after.as_deref().map(|after| after.get());
            if listed && after.is_some_and(|after| !super::reaches(&principal, project, after)) {
                (entry.before, entry.after) = (None, None);
            }
        }
    }
    Ok(Json(entries))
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
            if let Ok(e) = set.evaluate(key, &context, app.clock.unix()) {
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
        .and_then(|set| set.evaluate(key, &context, app.clock.unix()).ok()?.value?.as_bool())
        .unwrap_or(default)
}
