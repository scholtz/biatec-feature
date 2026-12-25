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
    // Members of other organizations do not show what they do elsewhere.
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(case when $1 = 'default' then to_jsonb(u) - 'password_hash'
                 else jsonb_build_object('id', id, 'provider', provider, 'username', username,
                     'display_name', display_name, 'disabled', disabled, 'groups', '[]'::jsonb)
                 end order by username), '[]')
             from users u where $1 = 'default' or exists (
                 select 1 from organization_roles where organization = $1 and user_id = u.id)",
        )
        .bind(&principal.organization)
        .fetch_one(&app.db)
        .await?,
    ))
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
    let id: Uuid = sqlx::query_scalar(
        "insert into users (provider, external_id, username, display_name, password_hash)
         values ('local', $1, $1, $2, $3) returning id",
    )
    .bind(&username)
    .bind(&body.display_name)
    .bind(hash)
    .fetch_one(&mut *tx)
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
    let (username, provider): (String, String) = sqlx::query_as(
        "update users set disabled = coalesce($2, disabled),
             password_hash = coalesce($3, password_hash)
         where id = $1 returning username, provider",
    )
    .bind(id)
    .bind(body.disabled)
    .bind(&hash)
    .fetch_one(&mut *tx)
    .await?;
    if hash.is_some() && provider != "local" {
        return Err(Error::Invalid(Message::PasswordInDirectory));
    }
    if hash.is_some() || body.disabled == Some(true) {
        sqlx::query("delete from sessions where user_id = $1").bind(id).execute(&mut *tx).await?;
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
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(to_jsonb(b) || jsonb_build_object('username', (
                 select username || ' (' || provider || ')' from users where id = b.user_id))
                 order by created_at), '[]')
             from organization_roles b where organization = $1",
        )
        .bind(&principal.organization)
        .fetch_one(&app.db)
        .await?,
    ))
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
        let member: bool = sqlx::query_scalar(
            "select exists (select 1 from organization_roles where organization = $1 and user_id = $2)",
        )
        .bind(&principal.organization)
        .bind(body.user_id)
        .fetch_one(&mut *tx)
        .await?;
        if !member {
            return Err(Error::NotFound(Message::ItemNotFound));
        }
    }
    let row: Value = sqlx::query_scalar(
        "insert into organization_roles as b (user_id, group_name, role, project, environment,
             organization)
         values ($1, $2, $3, $4, $5, $6) returning to_jsonb(b)",
    )
    .bind(body.user_id)
    .bind(&group)
    .bind(name(body.role)?)
    .bind(&body.project)
    .bind(&body.environment)
    .bind(&principal.organization)
    .fetch_one(&mut *tx)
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
    let before: Value = sqlx::query_scalar(
        "delete from organization_roles b where organization = $1 and id = $2 returning to_jsonb(b)",
    )
    .bind(&principal.organization)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let admins: i64 = sqlx::query_scalar(
        "select count(*) from organization_roles
         where organization = $1 and role = 'admin' and project is null and environment is null",
    )
    .bind(&principal.organization)
    .fetch_one(&mut *tx)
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
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(to_jsonb(t) - 'hash' order by created_at), '[]')
             from organization_tokens t where organization = $1",
        )
        .bind(&principal.organization)
        .fetch_one(&app.db)
        .await?,
    ))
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
    let id: Uuid = sqlx::query_scalar(
        "insert into organization_tokens (name, hash, hint, role, project, environment, created_by,
             expires_at, organization)
         values ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(days => $8), $9) returning id",
    )
    .bind(&body.name)
    .bind(sha256(&token))
    .bind(hint(&token))
    .bind(name(body.role)?)
    .bind(&body.project)
    .bind(&body.environment)
    .bind(&principal.name)
    .bind(body.expires_in_days)
    .bind(&principal.organization)
    .fetch_one(&mut *tx)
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
    let token: String = sqlx::query_scalar(
        "delete from organization_tokens where organization = $1 and id = $2 returning name",
    )
    .bind(&principal.organization)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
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
