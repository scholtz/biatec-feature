//! Organizations, their members and invitations.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Body, created, valid_name};
use crate::App;
use crate::auth::{self, OPERATOR, Permission, Principal, Role, SESSION_COOKIE, secret};
use crate::billing;
use crate::change::{AuditEntry, audit, name, republish};
use crate::db::{
    InvitationRecord, NewInvitation as InvitationToInsert, NewRole, OrganizationRecord,
    OrganizationSummary, Task, Transaction,
};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::{Message, Part};
use crate::model::valid_key;
use crate::setup::erase_soon;

/// The person behind a session. Tokens belong to an organization, so they
/// cannot join or create one.
fn person(principal: &Principal) -> Result<Uuid> {
    let id = principal.id.strip_prefix("user:").and_then(|id| id.parse().ok());
    id.ok_or(Error::Forbidden(Message::PersonRequired))
}

/// The next requests of this session act in the organization.
async fn enter(tx: &mut dyn Transaction, headers: &HeaderMap, organization: &str) -> Result<()> {
    let session = sha256(auth::cookie(headers, SESSION_COOKIE).ok_or(Error::Unauthorized)?);
    Ok(tx.enter_organization(&session, organization).await?)
}

/// The organizations of the caller.
pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Value>> {
    let Ok(user) = person(&principal) else {
        return Ok(Json(json!([{ "key": principal.organization, "current": true }])));
    };
    let memberships = app.db.organizations_of(user).await?;
    let rows = memberships.into_iter().map(|organization| {
        json!({ "key": organization.key, "name": organization.name,
                "approvals": organization.approvals,
                "current": organization.key == principal.organization })
    });
    Ok(Json(rows.collect()))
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
        tx.lock_task(Task::CreateOrganization).await?;
    }
    // A person alone could otherwise never change production.
    let approvals = false;
    tx.insert_organization(&body.key, valid_name(&body.name)?, approvals, user).await?;
    let row = serde_json::to_value(tx.organization(&body.key).await?)?;
    if principal.require_operator().is_err() {
        if tx.has_blocked_organization(user).await? {
            return Err(Error::Forbidden(Message::SignUpClosed));
        }
        limits::of_person(&mut *tx, user).await?;
        let month = billing::Period::of(billing::today(&*app.clock)).first_day();
        limits::creation(&mut *tx, user, &billing::day(month)).await?;
        if tx.count_organizations().await? > app.auth.max_organizations {
            return Err(Error::Forbidden(Message::SignUpClosed));
        }
    }
    let role = NewRole {
        organization: &body.key,
        user_id: Some(user),
        group_name: None,
        role: "admin",
        project: None,
        environment: None,
    };
    tx.insert_role(&role).await?;
    let entry = AuditEntry {
        organization: Some(&body.key),
        actor: &principal.name,
        action: "organization.create",
        target: &body.key,
        after: Some(row.clone()),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    if body.key != OPERATOR && principal.require_operator().is_err() {
        note_for_operator(&mut *tx, &principal.name, "organization.create", &body.key).await?;
    }
    enter(&mut *tx, &headers, &body.key).await?;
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
    if !tx.belongs_to(user, &body.organization).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    limits::lock(&mut *tx, &body.organization, None).await?;
    enter(&mut *tx, &headers, &body.organization).await?;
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
) -> Result<Json<OrganizationRecord>> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    // `limits::lock` keeps others from changing it between the two.
    let before = tx.organization(&principal.organization).await?;
    let name = body.name.as_deref().map(valid_name).transpose()?;
    tx.update_organization(&principal.organization, name, body.approvals).await?;
    let after = tx.organization(&principal.organization).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "organization.update",
        target: &principal.organization,
        before: Some(serde_json::to_value(before)?),
        after: Some(serde_json::to_value(&after)?),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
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
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    if principal.organization == OPERATOR || body.organization != principal.organization {
        return Err(Error::Conflict(Message::OrganizationNotConfirmed));
    }
    let mut tx = app.db.begin().await?;
    lock_everything(&mut *tx, &principal.organization).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    erase(&mut *tx, &principal.organization).await?;
    note_for_operator(&mut *tx, &principal.name, "organization.delete", &principal.organization)
        .await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

/// What a customer did with a whole organization stays with the operator, also when the
/// organization and its log are gone.
async fn note_for_operator(
    tx: &mut dyn Transaction,
    actor: &str,
    action: &str,
    organization: &str,
) -> Result<()> {
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor,
        action,
        target: organization,
        ..Default::default()
    };
    audit(tx, entry).await
}

/// In the order of `limits::lock`.
async fn lock_everything(tx: &mut dyn Transaction, organization: &str) -> Result<()> {
    tx.claim_projects_of(organization).await?;
    limits::lock(tx, organization, None).await
}

async fn erase(tx: &mut dyn Transaction, organization: &str) -> Result<()> {
    // What it owes stays, under a name that no organization can have.
    tx.set_aside_billing(organization, &format!("~{}", Uuid::new_v4().simple())).await?;
    tx.delete_organization(organization).await?;
    Ok(tx.announce().await?)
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
    lock_everything(&mut *tx, &organization).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    if !tx.organization(&organization).await?.blocked {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    erase(&mut *tx, &organization).await?;
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor: &principal.name,
        action: "organization.delete",
        target: &organization,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    erase_soon(&app.db);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn invitations(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<InvitationRecord>>> {
    principal.require_somewhere(Permission::MembersManage)?;
    let mut all = app.db.invitations(&principal.organization).await?;
    all.retain(|i| principal.permits(Permission::MembersManage, i.project.as_deref(), None));
    Ok(Json(all))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewInvitation {
    role: Role,
    /// Omit for all projects.
    project: Option<String>,
    /// Sends the invitation to this address, if the installation can send messages. The address
    /// is not stored. The invitation works for everybody who has the link.
    email: Option<String>,
    /// The language of the message, one of the languages of the program. Default: English.
    language: Option<String>,
}

pub async fn invite(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewInvitation>,
) -> Result<Response> {
    let project = body.project.as_deref();
    principal.require_permission(Permission::MembersManage, project, None)?;
    // Nobody invites with more than they have.
    principal.require_to_give(body.role.permissions(), project, None)?;
    let address = match body.email.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        None => None,
        Some(address) => {
            let public = app.auth.public_url.is_some();
            if !app.mailer.enabled() || !public {
                return Err(Error::Conflict(Message::MailNotSetUp));
            }
            let known = body.language.as_deref().is_none_or(crate::mail::templates::known_language);
            if !known {
                return Err(Error::Invalid(Message::InvalidBody { detail: "language".into() }));
            }
            let valid = crate::mail::valid_address(address);
            let invalid = |_| Error::Invalid(Message::InvalidBody { detail: "email".into() });
            Some(valid.map_err(invalid)?.to_owned())
        }
    };
    let invitation = secret("bfi_");
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, project).await?;
    principal.still_permitted(&mut *tx, Permission::MembersManage, project, None).await?;
    // The invitation is used while its author is an administrator here, so a role of the
    // organization that only manages members could write ones that never work.
    let creator = principal.person.as_deref().unwrap_or(&principal.id);
    if !tx.is_administrator(creator, &principal.organization, project, None).await? {
        let role = Part::from(Message::RoleAdmin);
        return Err(Error::Forbidden(Message::RoleRequired { role }));
    }
    let id = Uuid::new_v4();
    let row = InvitationToInsert {
        id,
        organization: &principal.organization,
        hash: &sha256(&invitation),
        role: &name(body.role)?,
        project: body.project.as_deref(),
        created_by: &principal.name,
        // A token has no more rights than its owner, who counts when it is used.
        creator,
    };
    tx.insert_invitation(&row).await?;
    limits::in_organization(&mut *tx, &principal.organization, Limit::Invitations).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "invitation.create",
        project: body.project.as_deref(),
        target: &id.to_string(),
        after: Some(json!({ "role": body.role })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    let organization = tx.organization(&principal.organization).await?;
    if address.is_some() {
        let waited = organization.created_at.is_older_than(app.auth.mail_wait);
        if !waited && principal.organization != crate::auth::OPERATOR {
            return Err(Error::Conflict(Message::MailTooSoon));
        }
        limits::mail(&mut *tx, &principal.organization).await?;
        let entry = AuditEntry {
            organization: Some(&principal.organization),
            actor: &principal.name,
            action: "invitation.mail",
            project,
            target: &id.to_string(),
            ..Default::default()
        };
        tx.append(&principal.organization, entry, Some(limits::MAIL_QUOTA)).await?;
    }
    tx.commit().await?;
    let mut answer = json!({ "id": id, "invitation": invitation });
    if let Some(address) = address {
        // After the commit: the invitation exists also when the message does not leave.
        let inviter = principal.name.rsplit_once(" (").map_or(principal.name.as_str(), |(n, _)| n);
        let invited = Invited {
            organization: &organization.name,
            inviter,
            role: body.role,
            address: &address,
        };
        let language = body.language.as_deref().unwrap_or("en");
        let sent = send_invitation(&app, &invited, language, &principal.organization, &invitation);
        // A server that stalls must not hold the answer with the secret of the invitation.
        let sent = tokio::time::timeout(std::time::Duration::from_secs(20), sent);
        answer["mail_sent"] = json!(sent.await.unwrap_or(false));
    }
    Ok(created(answer))
}

struct Invited<'a> {
    organization: &'a str,
    inviter: &'a str,
    role: Role,
    address: &'a str,
}

/// Whether the message has left. A failure is logged and the person who invites is told, as the
/// link can also be given by hand.
async fn send_invitation(
    app: &App,
    invited: &Invited<'_>,
    language: &str,
    organization: &str,
    secret: &str,
) -> bool {
    use crate::mail::templates::{self, INVITATION};
    let language = if templates::known_language(language) { language } else { "en" };
    let text = match super::mail::text_for(app, organization, &INVITATION, language).await {
        Ok(text) => text,
        Err(error) => {
            tracing::warn!(%error, "the text of an invitation is not available");
            return false;
        }
    };
    let link =
        format!("{}/invitation#{secret}", app.auth.public_url.as_deref().unwrap_or_default());
    let role = match invited.role {
        Role::Viewer => Message::RoleViewer,
        Role::Editor => Message::RoleEditor,
        Role::Approver => Message::RoleApprover,
        Role::Admin => Message::RoleAdmin,
    };
    let role = role.in_language(language);
    let values = [
        ("organization", invited.organization),
        ("inviter", invited.inviter),
        ("role", role.as_str()),
        ("days", templates::INVITATION_DAYS),
        ("link", link.as_str()),
    ];
    let restricted = super::mail::restricted(organization);
    let message = templates::compose(&INVITATION, language, &text, &values, restricted);
    let mail = crate::mail::Mail {
        to: invited.address.to_owned(),
        subject: message.subject,
        text: message.text,
        html: message.html,
    };
    match app.mailer.send(&mail).await {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(class = error.class(), "an invitation was not sent");
            false
        }
    }
}

pub async fn revoke_invitation(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_somewhere(Permission::MembersManage)?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, None).await?;
    let (role, project) = tx.invitation_scope(&principal.organization, id).await?;
    if !principal.permits(Permission::MembersManage, project.as_deref(), None) {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    // As for removing a role: nobody takes away more than they have.
    let given = serde_json::from_value::<Role>(role.into())?.permissions();
    principal.require_to_give(given, project.as_deref(), None)?;
    principal
        .still_permitted(&mut *tx, Permission::MembersManage, project.as_deref(), None)
        .await?;
    principal.still_permitted(&mut *tx, given, project.as_deref(), None).await?;
    tx.delete_invitation(&principal.organization, id).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "invitation.revoke",
        project: project.as_deref(),
        target: &id.to_string(),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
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
    let place = tx.invited_to(&hash).await?;
    let (organization, project) = place.ok_or(Error::NotFound(Message::InvitationInvalid))?;
    limits::lock(&mut *tx, &organization, project.as_deref()).await?;
    // Deleting makes each invitation usable once. A removed administrator must
    // not be able to return with an invitation of their own.
    let invitation = tx.open_invitation(&hash).await?;
    let invitation = invitation.ok_or(Error::NotFound(Message::InvitationInvalid))?;
    // Within the project of the invitation, whoever manages only it counts too.
    if !tx.is_administrator(&invitation.creator, &organization, project.as_deref(), None).await? {
        return Err(Error::NotFound(Message::InvitationInvalid));
    }
    tx.delete_invitation(&organization, invitation.id).await?;
    let role = NewRole {
        organization: &organization,
        user_id: Some(user),
        group_name: None,
        role: &invitation.role,
        project: project.as_deref(),
        environment: None,
    };
    tx.ensure_role(&role).await?;
    limits::in_organization(&mut *tx, &organization, Limit::Members).await?;
    let entry = AuditEntry {
        organization: Some(&organization),
        actor: &principal.name,
        action: "invitation.accept",
        project: project.as_deref(),
        target: &principal.name,
        after: Some(json!({ "role": invitation.role })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    enter(&mut *tx, &headers, &organization).await?;
    tx.commit().await?;
    Ok(Json(json!({ "organization": organization })))
}

/// Without the projects and flags of others.
pub async fn all(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<OrganizationSummary>>> {
    principal.require_operator()?;
    Ok(Json(app.db.all_organizations().await?))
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
    let projects = tx.lock_projects_of(&organization).await?;
    tx.lock_organization(&organization).await?;
    // Nobody can block the organization of the operator.
    if organization == OPERATOR || !tx.set_blocked(&organization, body.blocked).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    for project in &projects {
        republish(&mut *tx, project).await?;
    }
    let entry = AuditEntry {
        organization: Some(OPERATOR),
        actor: &principal.name,
        action: if body.blocked { "organization.block" } else { "organization.allow" },
        target: &organization,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    principal.recheck(&mut *tx, Role::Admin, None, None).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
