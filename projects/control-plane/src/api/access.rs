use crate::db;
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
use crate::auth::{OPERATOR, Principal, Role, hash_password, hint, secret};
use crate::change::{AuditEntry, audit, name};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;

pub async fn users(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require(Role::Admin, None, None)?;
    if principal.organization == OPERATOR {
        let rows: Vec<Value> = db::query_as(
            "select id, provider, external_id, username, display_name, groups, disabled, created_at,
                 last_login_at, last_organization
             from users order by username",
        )
        .fetch_all(&app.db)
        .await?;
        return Ok(Json(rows.into()));
    }
    // Members of other organizations do not show what they do elsewhere.
    let mut rows: Vec<Value> = db::query_as(
        "select id, provider, username, display_name, disabled from users u where exists (
             select 1 from organization_roles where organization = $1 and user_id = u.id)
         order by username",
    )
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    for row in &mut rows {
        row["groups"] = json!([]);
    }
    Ok(Json(rows.into()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewUser {
    username: String,
    #[serde(default)]
    display_name: String,
    /// At least 12 characters.
    password: String,
}

pub async fn create_user(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewUser>,
) -> Result<Response> {
    principal.require_operator()?;
    let username = body.username.trim().to_lowercase();
    if username.is_empty() {
        return Err(Error::Invalid(Message::UserNameRequired));
    }
    let hash = hash_password(&body.password)?;
    let mut tx = app.db.begin().await?;
    let id = Uuid::new_v4();
    db::query(
        "insert into users (id, provider, external_id, username, display_name, password_hash)
         values ($1, 'local', $2, $2, $3, $4)",
    )
    .bind(id)
    .bind(&username)
    .bind(&body.display_name)
    .bind(hash)
    .execute(&mut tx)
    .await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "user.create",
        target: &username,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UserUpdate {
    disabled: Option<bool>,
    /// Only for local users. Ends all sessions of the user.
    password: Option<String>,
}

pub async fn update_user(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
    Body(body): Body<UserUpdate>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    if body.disabled == Some(true) && principal.id == format!("user:{id}") {
        return Err(Error::Conflict(Message::CannotDisableYourself));
    }
    let hash = body.password.as_deref().map(hash_password).transpose()?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, None).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    db::query(
        "update users set disabled = coalesce($2, disabled),
             password_hash = coalesce($3, password_hash)
         where id = $1",
    )
    .bind(id)
    .bind(body.disabled)
    .bind(&hash)
    .execute(&mut tx)
    .await?;
    let (username, provider): (String, String) =
        db::query_as("select username, provider from users where id = $1")
            .bind(id)
            .fetch_one(&mut tx)
            .await?;
    if hash.is_some() && provider != "local" {
        return Err(Error::Invalid(Message::PasswordInDirectory));
    }
    if hash.is_some() || body.disabled == Some(true) {
        db::query("delete from sessions where user_id = $1").bind(id).execute(&mut tx).await?;
    }
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "user.update",
        target: &username,
        after: Some(json!({ "disabled": body.disabled, "password_changed": hash.is_some() })),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn bindings(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require(Role::Admin, None, None)?;
    let rows: Vec<Value> = db::query_as(
        "select id, user_id, group_name, role, project, environment, organization, created_at,
             (select username || ' (' || provider || ')' from users
                      where id = b.user_id) as username
         from organization_roles b where organization = $1 order by created_at",
    )
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewBinding {
    /// Either a user or a group.
    user_id: Option<Uuid>,
    /// Name of a directory group, for Active Directory the `sAMAccountName`.
    group_name: Option<String>,
    role: Role,
    /// Omit for all projects.
    project: Option<String>,
    /// Omit for all environments.
    environment: Option<String>,
}

pub async fn create_binding(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewBinding>,
) -> Result<Response> {
    principal.require(Role::Admin, None, None)?;
    let group = body.group_name.map(|g| g.trim().to_lowercase()).filter(|g| !g.is_empty());
    if body.user_id.is_some() == group.is_some() {
        return Err(Error::Invalid(Message::UserOrGroupRequired));
    }
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, body.project.as_deref()).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    if principal.organization != OPERATOR {
        // Others join with an invitation. This also keeps their names private.
        let member: bool = db::query_scalar(
            "select exists (select 1 from organization_roles where organization = $1 and user_id = $2)",
        )
        .bind(&principal.organization)
        .bind(body.user_id)
        .fetch_one(&mut tx)
        .await?;
        if !member {
            return Err(Error::NotFound(Message::ItemNotFound));
        }
    }
    let id = Uuid::new_v4();
    db::query(
        "insert into organization_roles (id, user_id, group_name, role, project, environment,
             organization)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(body.user_id)
    .bind(&group)
    .bind(name(body.role)?)
    .bind(&body.project)
    .bind(&body.environment)
    .bind(&principal.organization)
    .execute(&mut tx)
    .await?;
    let row: Value = db::query_as(
        "select id, user_id, group_name, role, project, environment, organization, created_at
         from organization_roles where id = $1",
    )
    .bind(id)
    .fetch_one(&mut tx)
    .await?;
    let target = group.or(body.user_id.map(|id| id.to_string())).unwrap_or_default();
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "role_binding.create",
        project: body.project.as_deref(),
        environment: body.environment.as_deref(),
        target: &target,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(created(row))
}

pub async fn delete_binding(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require(Role::Admin, None, None)?;
    let mut tx = app.db.begin().await?;
    // Otherwise two administrators could remove each other at the same moment.
    limits::lock(&mut tx, &principal.organization, None).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    let before: Value = db::query_as(
        "select id, user_id, group_name, role, project, environment, organization, created_at
         from organization_roles where organization = $1 and id = $2 for update",
    )
    .bind(&principal.organization)
    .bind(id)
    .fetch_one(&mut tx)
    .await?;
    db::query("delete from organization_roles where id = $1").bind(id).execute(&mut tx).await?;
    let admins: i64 = db::query_scalar(
        "select count(*) from organization_roles
         where organization = $1 and role = 'admin' and project is null and environment is null",
    )
    .bind(&principal.organization)
    .fetch_one(&mut tx)
    .await?;
    if admins == 0 {
        return Err(Error::Conflict(Message::LastAdministrator));
    }
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "role_binding.delete",
        target: &id.to_string(),
        before: Some(before),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn tokens(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require(Role::Admin, None, None)?;
    let rows: Vec<Value> = db::query_as(
        "select id, name, hint, role, project, environment, organization, created_by, created_at,
             expires_at
         from organization_tokens where organization = $1 order by created_at",
    )
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewToken {
    name: String,
    role: Role,
    /// Omit for all projects.
    project: Option<String>,
    /// Omit for all environments.
    environment: Option<String>,
    /// Omit for a token that does not expire.
    expires_in_days: Option<i32>,
}

pub async fn create_token(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewToken>,
) -> Result<Response> {
    principal.require(Role::Admin, None, None)?;
    let token = secret("bft_");
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, body.project.as_deref()).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    let id = Uuid::new_v4();
    db::query(
        "insert into organization_tokens (id, name, hash, hint, role, project, environment,
             created_by, expires_at, organization)
         values ($1, $2, $3, $4, $5, $6, $7, $8, now() + make_interval(days => $9), $10)",
    )
    .bind(id)
    .bind(&body.name)
    .bind(sha256(&token))
    .bind(hint(&token))
    .bind(name(body.role)?)
    .bind(&body.project)
    .bind(&body.environment)
    .bind(&principal.name)
    .bind(body.expires_in_days)
    .bind(&principal.organization)
    .execute(&mut tx)
    .await?;
    limits::in_organization(&mut tx, &principal.organization, Limit::Tokens).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "token.create",
        project: body.project.as_deref(),
        environment: body.environment.as_deref(),
        target: &body.name,
        after: Some(json!({ "role": body.role })),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id, "token": token })))
}

pub async fn delete_token(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require(Role::Admin, None, None)?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, None).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    let token: String = db::query_scalar(
        "select name from organization_tokens where organization = $1 and id = $2 for update",
    )
    .bind(&principal.organization)
    .bind(id)
    .fetch_one(&mut tx)
    .await?;
    db::query("delete from organization_tokens where id = $1").bind(id).execute(&mut tx).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "token.revoke",
        target: &token,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
