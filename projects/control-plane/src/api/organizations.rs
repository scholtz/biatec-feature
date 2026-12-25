//! Organizations, their members and invitations.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{self, OPERATOR, Principal, Role, SESSION_COOKIE, secret};
use crate::change::{AuditEntry, audit, name, notify};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::valid_key;
use crate::setup::erase_soon;

/// The person behind a session. Tokens belong to an organization, so they
/// cannot join or create one.
fn person(principal: &Principal) -> Result<Uuid> {
    let id = principal.id.strip_prefix("user:").and_then(|id| id.parse().ok());
    id.ok_or(Error::Forbidden(Message::PersonRequired))
}

/// Any number that nothing else uses.
const CREATION_LOCK: i64 = 0x6f72_6773;

async fn enter(tx: &mut PgConnection, headers: &HeaderMap, organization: &str) -> Result<()> {
    let session = sha256(auth::cookie(headers, SESSION_COOKIE).ok_or(Error::Unauthorized)?);
    // The person before the session, as when an account is disabled.
    for query in [
        "update users set last_organization = $2
         where id = (select user_id from sessions where hash = $1)",
        "update sessions set organization = $2 where hash = $1",
    ] {
        sqlx::query(query).bind(&session).bind(organization).execute(&mut *tx).await?;
    }
    Ok(())
}

fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(Error::Invalid(Message::OrganizationNameLength));
    }
    Ok(name)
}

/// The organizations of the caller.
pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    let Ok(user) = person(&principal) else {
        return Ok(Json(json!([{ "key": principal.organization, "current": true }])));
    };
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(jsonb_build_object('key', o.key, 'name', o.name,
                 'approvals', o.approvals, 'current', o.key = $2) order by o.name, o.key), '[]')
             from organizations o where o.key in (select organization_of($1))",
        )
        .bind(user)
        .bind(&principal.organization)
        .fetch_one(&app.db)
        .await?,
    ))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewOrganization {
    /// Part of the key of every project. Cannot be changed later.
    key: String,
    name: String,
}

pub async fn create(
    State(app): State<App>,
    principal: Principal,
    headers: HeaderMap,
    Body(body): Body<NewOrganization>,
) -> Result<Response> {
    let user = person(&principal)?;
    if !app.auth.sign_up && principal.require_operator().is_err() {
        return Err(Error::Forbidden(Message::SignUpClosed));
    }
    if !valid_key(&body.key) {
        return Err(Error::Invalid(Message::InvalidKey));
    }
    let mut tx = app.db.begin().await?;
    if principal.require_operator().is_err() {
        // One after the other, so that they count each other.
        sqlx::query("select pg_advisory_xact_lock($1)")
            .bind(CREATION_LOCK)
            .execute(&mut *tx)
            .await?;
    }
    // A person alone could otherwise never change production.
    let row: Value = sqlx::query_scalar(
        "insert into organizations as o (key, name, approvals, created_by)
         values ($1, $2, false, $3) returning to_jsonb(o) - 'created_by'",
    )
    .bind(&body.key)
    .bind(valid_name(&body.name)?)
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    if principal.require_operator().is_err() {
        limits::of_person(&mut tx, user).await?;
        let all: i64 =
            sqlx::query_scalar("select count(*) from organizations").fetch_one(&mut *tx).await?;
        if all > app.auth.max_organizations {
            return Err(Error::Forbidden(Message::SignUpClosed));
        }
    }
    sqlx::query(
        "insert into organization_roles (organization, user_id, role) values ($1, $2, 'admin')",
    )
    .bind(&body.key)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    let entry = AuditEntry {
        organization: Some(&body.key),
        actor: &principal.name,
        action: "organization.create",
        target: &body.key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    enter(&mut tx, &headers, &body.key).await?;
    tx.commit().await?;
    Ok(created(row))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    organization: String,
}

/// The next requests of this session act in another organization.
pub async fn select(
    State(app): State<App>,
    principal: Principal,
    headers: HeaderMap,
    Body(body): Body<Selection>,
) -> Result<StatusCode> {
    let user = person(&principal)?;
    let mut tx = app.db.begin().await?;
    let member: bool = sqlx::query_scalar("select $2 in (select organization_of($1))")
        .bind(user)
        .bind(&body.organization)
        .fetch_one(&mut *tx)
        .await?;
    if !member {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    limits::lock(&mut tx, &body.organization, None).await?;
    enter(&mut tx, &headers, &body.organization).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrganizationUpdate {
    name: Option<String>,
    /// Changes in protected environments need a second person.
    approvals: Option<bool>,
}

pub async fn update(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<OrganizationUpdate>,
) -> Result<Json<Value>> {
    principal.require(Role::Admin, None, None)?;
    let mut tx = app.db.begin().await?;
    let (before, after): (Value, Value) = sqlx::query_as(
        "with old as (select * from organizations where key = $1 for no key update)
         update organizations o set name = coalesce($2, o.name),
             approvals = coalesce($3, o.approvals)
         from old where o.key = old.key
         returning to_jsonb(old) - 'created_by', to_jsonb(o) - 'created_by'",
    )
    .bind(&principal.organization)
    .bind(body.name.as_deref().map(valid_name).transpose()?)
    .bind(body.approvals)
    .fetch_one(&mut *tx)
    .await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "organization.update",
        target: &principal.organization,
        before: Some(before),
        after: Some(after.clone()),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(Json(after))
}

/// Deletes everything, also the history. The key in the body protects against
/// a request that was meant for another organization.
pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<Selection>,
) -> Result<StatusCode> {
    principal.require(Role::Admin, None, None)?;
    if principal.organization == OPERATOR || body.organization != principal.organization {
        return Err(Error::Conflict(Message::OrganizationNotConfirmed));
    }
    let mut tx = app.db.begin().await?;
    sqlx::query("set local biatec.erase = 'on'").execute(&mut *tx).await?;
    // In the order of `limits::lock`.
    sqlx::query("select 1 from projects where organization = $1 order by key for update")
        .bind(&principal.organization)
        .execute(&mut *tx)
        .await?;
    for query in
        ["delete from organizations where key = $1", "delete from audit where organization = $1"]
    {
        sqlx::query(query).bind(&principal.organization).execute(&mut *tx).await?;
    }
    notify(&mut tx).await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn invitations(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require(Role::Admin, None, None)?;
    Ok(Json(
        sqlx::query_scalar(
            "select coalesce(jsonb_agg(to_jsonb(i) - 'hash' - 'creator' order by created_at), '[]')
             from invitations i where organization = $1 and expires_at > now()",
        )
        .bind(&principal.organization)
        .fetch_one(&app.db)
        .await?,
    ))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewInvitation {
    role: Role,
    /// Omit for all projects.
    project: Option<String>,
}

pub async fn invite(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewInvitation>,
) -> Result<Response> {
    principal.require(Role::Admin, None, None)?;
    let invitation = secret("bfi_");
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, body.project.as_deref()).await?;
    let id: Uuid = sqlx::query_scalar(
        "insert into invitations (organization, hash, role, project, created_by, creator)
         values ($1, $2, $3, $4, $5, $6) returning id",
    )
    .bind(&principal.organization)
    .bind(sha256(&invitation))
    .bind(name(body.role)?)
    .bind(&body.project)
    .bind(&principal.name)
    .bind(&principal.id)
    .fetch_one(&mut *tx)
    .await?;
    limits::in_organization(&mut tx, &principal.organization, Limit::Invitations).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "invitation.create",
        project: body.project.as_deref(),
        target: &id.to_string(),
        after: Some(json!({ "role": body.role })),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id, "invitation": invitation })))
}

pub async fn revoke_invitation(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require(Role::Admin, None, None)?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut tx, &principal.organization, None).await?;
    sqlx::query_scalar::<_, Uuid>(
        "delete from invitations where organization = $1 and id = $2 returning id",
    )
    .bind(&principal.organization)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "invitation.revoke",
        target: &id.to_string(),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    invitation: String,
}

pub async fn accept(
    State(app): State<App>,
    principal: Principal,
    headers: HeaderMap,
    Body(body): Body<Acceptance>,
) -> Result<Json<Value>> {
    let user = person(&principal)?;
    let mut tx = app.db.begin().await?;
    let hash = sha256(&body.invitation);
    let place: Option<(String, Option<String>)> =
        sqlx::query_as("select organization, project from invitations where hash = $1")
            .bind(&hash)
            .fetch_optional(&mut *tx)
            .await?;
    let (organization, project) = place.ok_or(Error::NotFound(Message::InvitationInvalid))?;
    limits::lock(&mut tx, &organization, project.as_deref()).await?;
    // Deleting makes each invitation usable once. A removed administrator must
    // not be able to return with an invitation of their own.
    let row: Option<(String, String, Option<String>)> = sqlx::query_as(
        "delete from invitations i where hash = $1 and expires_at > now() and (
             exists (select 1 from organization_roles b join users u on b.user_id = u.id
                 or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                     and b.group_name = any(u.groups))
                 where i.creator = 'user:' || u.id and not u.disabled
                   and b.organization = i.organization and b.role = 'admin'
                   and b.project is null and b.environment is null)
             or exists (select 1 from organization_tokens t
                 where i.creator = 'token:' || t.id and t.organization = i.organization
                   and (t.expires_at is null or t.expires_at > now())))
         returning organization, role, project",
    )
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;
    let (organization, role, project) = row.ok_or(Error::NotFound(Message::InvitationInvalid))?;
    sqlx::query(
        "insert into organization_roles (organization, user_id, role, project) values ($1, $2, $3, $4)
         on conflict do nothing",
    )
    .bind(&organization)
    .bind(user)
    .bind(&role)
    .bind(&project)
    .execute(&mut *tx)
    .await?;
    limits::in_organization(&mut tx, &organization, Limit::Members).await?;
    let entry = AuditEntry {
        organization: Some(&organization),
        actor: &principal.name,
        action: "invitation.accept",
        project: project.as_deref(),
        target: &principal.name,
        after: Some(json!({ "role": role })),
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    enter(&mut tx, &headers, &organization).await?;
    tx.commit().await?;
    Ok(Json(json!({ "organization": organization })))
}
