use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{OPERATOR, Permission, Principal, hint, secret};
use crate::change::{AuditEntry, audit, lock_project, republish};
use crate::db::{
    NewProject as ProjectToInsert, NewSdkKey as KeyToInsert, ProjectRecord, ProjectSummary,
    SdkKeyRecord,
};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::valid_key;
use crate::setup::{OWN_PROJECT, erase_soon};

pub async fn list(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<ProjectSummary>>> {
    let mut projects = app.db.projects(&principal.organization).await?;
    projects.retain(|p| principal.require_view(&p.project.key).is_ok());
    Ok(Json(projects))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewProject {
    key: String,
    name: String,
    #[serde(default)]
    description: String,
}

pub async fn create(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewProject>,
) -> Result<Response> {
    principal.require_permission(Permission::ProjectManage, None, None)?;
    if !valid_key(&body.key) {
        return Err(Error::Invalid(Message::InvalidKey));
    }
    // Edges know projects by their key, so it is unique in the installation.
    // Keys have no dot, so nobody can take the key of another organization.
    let key = match principal.organization.as_str() {
        OPERATOR => body.key,
        organization => format!("{organization}.{}", body.key),
    };
    let mut tx = app.db.begin().await?;
    let project = ProjectToInsert {
        key: &key,
        name: &body.name,
        description: &body.description,
        organization: &principal.organization,
    };
    limits::lock(&mut *tx, &principal.organization, Some(&key)).await?;
    principal.still_permitted(&mut *tx, Permission::ProjectManage, None, None).await?;
    tx.insert_project(&project).await?;
    let row = serde_json::to_value(tx.project(&key).await?)?;
    limits::in_organization(&mut *tx, &principal.organization, Limit::Projects).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "project.create",
        project: Some(&key),
        target: &key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    republish(&mut *tx, &key).await?;
    tx.commit().await?;
    Ok(created(row))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectUpdate {
    name: Option<String>,
    description: Option<String>,
}

pub async fn update(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<ProjectUpdate>,
) -> Result<Json<ProjectRecord>> {
    principal.require_permission(Permission::ProjectManage, Some(&project), None)?;
    let mut tx = app.db.begin().await?;
    // Claimed like for a deletion: a shared lock of the project could not become the one for
    // the change while somebody holds another and waits for the organization.
    if !tx.claim_project(&project).await? {
        return Err(Error::NotFound(Message::ProjectNotFound { project: (&project).into() }));
    }
    limits::lock(&mut *tx, &principal.organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::ProjectManage, Some(&project), None).await?;
    tx.update_project(&project, body.name.as_deref(), body.description.as_deref()).await?;
    let row = tx.project(&project).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "project.update",
        project: Some(&project),
        target: &project,
        after: Some(serde_json::to_value(&row)?),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(Json(row))
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::ProjectManage, None, None)?;
    principal.require_view(&project)?;
    if project == OWN_PROJECT {
        return Err(Error::Conflict(Message::OwnProject));
    }
    let mut tx = app.db.begin().await?;
    // The strongest lock at once: others can get one that allows `lock_project`,
    // and then wait for the organization.
    if !tx.claim_project(&project).await? {
        return Err(Error::NotFound(Message::ProjectNotFound { project: (&project).into() }));
    }
    let live = tx.count_live_flags(&project).await?;
    if live > 0 {
        return Err(Error::Conflict(Message::ProjectHasLiveFlags {
            count: live.to_string().into(),
        }));
    }
    // Roles, tokens and invitations for the project go with it.
    limits::lock(&mut *tx, &principal.organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::ProjectManage, None, None).await?;
    tx.delete_project(&project).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "project.delete",
        project: Some(&project),
        target: &project,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.announce().await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn sdk_keys(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<SdkKeyRecord>>> {
    principal.require_view(&project)?;
    let mut keys = app.db.sdk_keys(&project).await?;
    keys.retain(|key| principal.sees(&project, &key.environment));
    Ok(Json(keys))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewSdkKey {
    environment: String,
    kind: SdkKeyKind,
    name: String,
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SdkKeyKind {
    /// Evaluates all flags. Keep it secret.
    Server,
    /// Evaluates client visible flags. May be published.
    Client,
}

pub async fn create_sdk_key(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
    Body(body): Body<NewSdkKey>,
) -> Result<Response> {
    principal.require_permission(
        Permission::ProjectManage,
        Some(&project),
        Some(&body.environment),
    )?;
    let (kind, prefix) = match body.kind {
        SdkKeyKind::Server => ("server", "bfs_"),
        SdkKeyKind::Client => ("client", "bfc_"),
    };
    let key = secret(prefix);
    let mut tx = app.db.begin().await?;
    lock_project(&mut *tx, &project).await?;
    limits::lock(&mut *tx, &principal.organization, None).await?;
    principal
        .still_permitted(
            &mut *tx,
            Permission::ProjectManage,
            Some(&project),
            Some(&body.environment),
        )
        .await?;
    let id = Uuid::new_v4();
    let row = KeyToInsert {
        id,
        project: &project,
        environment: &body.environment,
        kind,
        name: &body.name,
        hash: &sha256(&key),
        hint: &hint(&key),
        created_by: &principal.name,
    };
    tx.insert_sdk_key(&row).await?;
    limits::in_project(&mut *tx, &project, Limit::SdkKeys).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "sdk_key.create",
        project: Some(&project),
        environment: Some(&body.environment),
        target: &body.name,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    republish(&mut *tx, &project).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id, "key": key })))
}

pub async fn delete_sdk_key(
    State(app): State<App>,
    principal: Principal,
    Path((project, id)): Path<(String, Uuid)>,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    principal.require_view(&project)?;
    lock_project(&mut *tx, &project).await?;
    // Before the key: the deletion of an environment holds this lock and then needs it.
    limits::lock(&mut *tx, &principal.organization, None).await?;
    let key = tx.sdk_key(&project, id).await?;
    // A key of an environment that the caller cannot see is answered like one that is not there.
    if !principal.sees(&project, &key.environment) {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    principal.require_permission(
        Permission::ProjectManage,
        Some(&project),
        Some(&key.environment),
    )?;
    principal
        .still_permitted(
            &mut *tx,
            Permission::ProjectManage,
            Some(&project),
            Some(&key.environment),
        )
        .await?;
    tx.delete_sdk_key(id).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "sdk_key.revoke",
        project: Some(&project),
        environment: Some(&key.environment),
        target: &key.name,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    republish(&mut *tx, &project).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
