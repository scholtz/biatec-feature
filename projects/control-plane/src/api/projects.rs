use crate::db::{self, Tx};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{OPERATOR, Principal, Role, hint, secret};
use crate::change::{AuditEntry, audit, lock_project, notify, republish};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::valid_key;
use crate::setup::{OWN_PROJECT, erase_soon};

pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    let all: Vec<Value> = db::query_as(
        "select key, name, description, organization, created_at,
             (select count(*) from flags where project = p.key and not archived) as flags,
             (select count(*) from change_requests where project = p.key and status = 'open')
                 as open_change_requests,
             (select count(*) from experiments where project = p.key and status = 'running')
                 as running_experiments
         from projects p where organization = $1 order by name",
    )
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    let visible = |p: &Value| p["key"].as_str().is_some_and(|k| principal.require_view(k).is_ok());
    Ok(Json(all.into_iter().filter(visible).collect()))
}

async fn read(tx: &mut Tx, project: &str) -> Result<Value> {
    let row = db::query_as(
        "select key, name, description, organization, created_at from projects where key = $1",
    );
    Ok(row.bind(project).fetch_one(tx).await?)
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
    principal.require(Role::Admin, None, None)?;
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
    db::query(
        "insert into projects (key, name, description, organization) values ($1, $2, $3, $4)",
    )
    .bind(&key)
    .bind(&body.name)
    .bind(&body.description)
    .bind(&principal.organization)
    .execute(&mut tx)
    .await?;
    let row = read(&mut tx, &key).await?;
    limits::in_organization(&mut tx, &principal.organization, Limit::Projects).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "project.create",
        project: Some(&key),
        target: &key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    republish(&mut tx, &key).await?;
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
) -> Result<Json<Value>> {
    principal.require(Role::Admin, Some(&project), None)?;
    let mut tx = app.db.begin().await?;
    db::query(
        "update projects set name = coalesce($2, name), description = coalesce($3, description)
         where key = $1",
    )
    .bind(&project)
    .bind(body.name)
    .bind(body.description)
    .execute(&mut tx)
    .await?;
    let row = read(&mut tx, &project).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "project.update",
        project: Some(&project),
        target: &project,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(Json(row))
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<StatusCode> {
    principal.require(Role::Admin, None, None)?;
    principal.require_view(&project)?;
    if project == OWN_PROJECT {
        return Err(Error::Conflict(Message::OwnProject));
    }
    let mut tx = app.db.begin().await?;
    // The strongest lock at once: others can get one that allows `lock_project`,
    // and then wait for the organization.
    db::query_scalar::<i32>("select 1 from projects where key = $1 for update")
        .bind(&project)
        .fetch_optional(&mut tx)
        .await?
        .ok_or_else(|| Error::NotFound(Message::ProjectNotFound { project: (&project).into() }))?;
    let live: i64 = db::query_scalar(
        "select count(*) from flags f join flag_configs c on c.project = f.project and c.flag = f.key
             join environments e on e.key = c.environment
         where f.project = $1 and not f.archived and e.protected
           and (c.config ->> 'enabled')::boolean",
    )
    .bind(&project)
    .fetch_one(&mut tx)
    .await?;
    if live > 0 {
        return Err(Error::Conflict(Message::ProjectHasLiveFlags {
            count: live.to_string().into(),
        }));
    }
    // Roles, tokens and invitations for the project go with it.
    limits::lock(&mut tx, &principal.organization, None).await?;
    db::query("delete from projects where key = $1").bind(&project).execute(&mut tx).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "project.delete",
        project: Some(&project),
        target: &project,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    notify(&mut tx).await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn sdk_keys(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Value>> {
    principal.require_view(&project)?;
    let rows: Vec<Value> = db::query_as(
        "select id, project, environment, kind, name, hint, created_by, created_at
         from sdk_keys where project = $1 order by environment, created_at",
    )
    .bind(project)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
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
    principal.require(Role::Admin, Some(&project), Some(&body.environment))?;
    let (kind, prefix) = match body.kind {
        SdkKeyKind::Server => ("server", "bfs_"),
        SdkKeyKind::Client => ("client", "bfc_"),
    };
    let key = secret(prefix);
    let mut tx = app.db.begin().await?;
    lock_project(&mut tx, &project).await?;
    limits::lock(&mut tx, &principal.organization, None).await?;
    principal.still_administrator(&mut tx, Some(&project), Some(&body.environment)).await?;
    let id = Uuid::new_v4();
    db::query(
        "insert into sdk_keys (id, project, environment, kind, name, hash, hint, created_by)
         values ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(&project)
    .bind(&body.environment)
    .bind(kind)
    .bind(&body.name)
    .bind(sha256(&key))
    .bind(hint(&key))
    .bind(&principal.name)
    .execute(&mut tx)
    .await?;
    limits::in_project(&mut tx, &project, Limit::SdkKeys).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "sdk_key.create",
        project: Some(&project),
        environment: Some(&body.environment),
        target: &body.name,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    republish(&mut tx, &project).await?;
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
    lock_project(&mut tx, &project).await?;
    let (environment, name): (String, String) = db::query_as(
        "select environment, name from sdk_keys where project = $1 and id = $2 for update",
    )
    .bind(&project)
    .bind(id)
    .fetch_one(&mut tx)
    .await?;
    principal.require(Role::Admin, Some(&project), Some(&environment))?;
    db::query("delete from sdk_keys where id = $1").bind(id).execute(&mut tx).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "sdk_key.revoke",
        project: Some(&project),
        environment: Some(&environment),
        target: &name,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    republish(&mut tx, &project).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
