//! Organizations, their members and invitations.

use crate::db::{self, Tx};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{self, OPERATOR, Principal, Role, SESSION_COOKIE, secret};
use crate::change::{AuditEntry, audit, name, notify, republish};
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

async fn enter(tx: &mut Tx, headers: &HeaderMap, organization: &str) -> Result<()> {
    let session = sha256(auth::cookie(headers, SESSION_COOKIE).ok_or(Error::Unauthorized)?);
    // The person before the session, as when an account is disabled.
    for query in [
        "update users set last_organization = $2
         where id = (select user_id from sessions where hash = $1)",
        "update sessions set organization = $2 where hash = $1",
    ] {
        db::query(query).bind(&session).bind(organization).execute(&mut *tx).await?;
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

/// Without the person who created it.
async fn read(tx: &mut Tx, organization: &str) -> Result<Value> {
    let row = db::query_as(
        "select key, name, approvals, blocked, created_at from organizations where key = $1",
    );
    Ok(row.bind(organization).fetch_one(tx).await?)
}

/// The organizations of the caller.
pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    let Ok(user) = person(&principal) else {
        return Ok(Json(json!([{ "key": principal.organization, "current": true }])));
    };
    let rows: Vec<Value> = db::query_as(
        "select key, name, approvals, key = $2 as current from organizations
         where key in (select organization_of($1)) order by name, key",
    )
    .bind(user)
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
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
        tx.lock_number(CREATION_LOCK).await?;
    }
    // A person alone could otherwise never change production.
    db::query(
        "insert into organizations (key, name, approvals, created_by) values ($1, $2, false, $3)",
    )
    .bind(&body.key)
    .bind(valid_name(&body.name)?)
    .bind(user)
    .execute(&mut tx)
    .await?;
    let row = read(&mut tx, &body.key).await?;
    if principal.require_operator().is_err() {
        if limits::is_blocked(&mut tx, user).await? {
            return Err(Error::Forbidden(Message::SignUpClosed));
        }
        limits::of_person(&mut tx, user).await?;
        let all: i64 =
            db::query_scalar("select count(*) from organizations").fetch_one(&mut tx).await?;
        if all > app.auth.max_organizations {
            return Err(Error::Forbidden(Message::SignUpClosed));
        }
    }
    db::query(
        "insert into organization_roles (organization, user_id, role) values ($1, $2, 'admin')",
    )
    .bind(&body.key)
    .bind(user)
    .execute(&mut tx)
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
    let member: bool = db::query_scalar("select $2 in (select organization_of($1))")
        .bind(user)
        .bind(&body.organization)
        .fetch_one(&mut tx)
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
    limits::lock(&mut tx, &principal.organization, None).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    // `limits::lock` keeps others from changing it between the two.
    let before = read(&mut tx, &principal.organization).await?;
    db::query(
        "update organizations set name = coalesce($2, name), approvals = coalesce($3, approvals)
         where key = $1",
    )
    .bind(&principal.organization)
    .bind(body.name.as_deref().map(valid_name).transpose()?)
    .bind(body.approvals)
    .execute(&mut tx)
    .await?;
    let after = read(&mut tx, &principal.organization).await?;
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
    lock_everything(&mut tx, &principal.organization).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    erase(&mut tx, &principal.organization).await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

/// In the order of `limits::lock`.
async fn lock_everything(tx: &mut Tx, organization: &str) -> Result<()> {
    db::query("select 1 from projects where organization = $1 order by key for update")
        .bind(organization)
        .execute(&mut *tx)
        .await?;
    limits::lock(tx, organization, None).await
}

async fn erase(tx: &mut Tx, organization: &str) -> Result<()> {
    db::query("set local biatec.erase = 'on'").execute(&mut *tx).await?;
    for query in
        ["delete from organizations where key = $1", "delete from audit where organization = $1"]
    {
        db::query(query).bind(organization).execute(&mut *tx).await?;
    }
    notify(tx).await
}

/// Its own administrators cannot do it any more. The operator has to block an
/// organization first, so that nobody deletes one that is in use by mistake.
pub async fn delete_blocked(
    State(app): State<App>,
    principal: Principal,
    Path(organization): Path<String>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    lock_everything(&mut tx, &organization).await?;
    principal.still_administrator(&mut tx, None, None).await?;
    db::query_scalar::<String>("select key from organizations where key = $1 and blocked")
        .bind(&organization)
        .fetch_one(&mut tx)
        .await?;
    erase(&mut tx, &organization).await?;
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor: &principal.name,
        action: "organization.delete",
        target: &organization,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn invitations(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require(Role::Admin, None, None)?;
    let rows: Vec<Value> = db::query_as(
        "select id, organization, role, project, created_by, created_at, expires_at
         from invitations where organization = $1 and expires_at > now() order by created_at",
    )
    .bind(&principal.organization)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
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
    principal.still_administrator(&mut tx, None, None).await?;
    let id = Uuid::new_v4();
    db::query(
        "insert into invitations (id, organization, hash, role, project, created_by, creator)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(&principal.organization)
    .bind(sha256(&invitation))
    .bind(name(body.role)?)
    .bind(&body.project)
    .bind(&principal.name)
    .bind(&principal.id)
    .execute(&mut tx)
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
    principal.still_administrator(&mut tx, None, None).await?;
    let revoked = db::query("delete from invitations where organization = $1 and id = $2")
        .bind(&principal.organization)
        .bind(id)
        .execute(&mut tx)
        .await?;
    if revoked == 0 {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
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
        db::query_as("select organization, project from invitations where hash = $1")
            .bind(&hash)
            .fetch_optional(&mut tx)
            .await?;
    let (organization, project) = place.ok_or(Error::NotFound(Message::InvitationInvalid))?;
    limits::lock(&mut tx, &organization, project.as_deref()).await?;
    // Deleting makes each invitation usable once. A removed administrator must
    // not be able to return with an invitation of their own.
    let row: Option<(Uuid, String, String, Option<String>)> = db::query_as(
        "select id, organization, role, project from invitations
         where hash = $1 and expires_at > now()
             and is_administrator(creator, organization, null, null) for update",
    )
    .bind(&hash)
    .fetch_optional(&mut tx)
    .await?;
    let (id, organization, role, project) =
        row.ok_or(Error::NotFound(Message::InvitationInvalid))?;
    db::query("delete from invitations where id = $1").bind(id).execute(&mut tx).await?;
    db::query(
        "insert into organization_roles (organization, user_id, role, project) values ($1, $2, $3, $4)
         on conflict do nothing",
    )
    .bind(&organization)
    .bind(user)
    .bind(&role)
    .bind(&project)
    .execute(&mut tx)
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

/// Without the projects and flags of others.
pub async fn all(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    principal.require_operator()?;
    let rows: Vec<Value> = db::query_as(
        "select key, name, blocked, created_at,
             (select username || ' (' || provider || ')' from users where id = o.created_by)
                 as created_by,
             (select count(*) from projects where organization = o.key) as projects
         from organizations o order by o.created_at desc, o.key",
    )
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows.into()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Blocking {
    /// Nobody can work in a blocked organization, and its tokens and SDK keys do
    /// not work. Everything in it is kept.
    blocked: bool,
}

pub async fn block(
    State(app): State<App>,
    principal: Principal,
    Path(organization): Path<String>,
    Body(body): Body<Blocking>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let mut tx = app.db.begin().await?;
    // In the order of `limits::lock`.
    let projects: Vec<String> = db::query_scalar(
        "select key from projects where organization = $1 order by key for no key update",
    )
    .bind(&organization)
    .fetch_all(&mut tx)
    .await?;
    let found = db::query("update organizations set blocked = $2 where key = $1 and key <> $3")
        .bind(&organization)
        .bind(body.blocked)
        .bind(OPERATOR)
        .execute(&mut tx)
        .await?;
    if found == 0 {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    for project in &projects {
        republish(&mut tx, project).await?;
    }
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor: &principal.name,
        action: if body.blocked { "organization.block" } else { "organization.allow" },
        target: &organization,
        ..Default::default()
    };
    audit(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
