use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{
    LONGEST_NAME, OPERATOR, Permission, Permissions, Principal, Role, custom_role_key,
    hash_password, hint, permissions_of, secret,
};
use crate::change::{AuditEntry, audit, name};
use crate::db::{
    MemberRecord, NewRole, NewToken as TokenToInsert, NewUser as UserToInsert, RoleBinding,
    TokenRecord,
};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;

/// Tokens of a person who does not administer the organization.
const TOKENS_PER_PERSON: i64 = 10;

/// Members of other organizations do not show what they do elsewhere.
#[derive(Serialize)]
struct Member {
    #[serde(flatten)]
    person: MemberRecord,
    groups: [&'static str; 0],
}

pub async fn users(State(app): State<App>, principal: Principal) -> Result<Response> {
    // Also those who manage only a project: they choose among the members.
    principal.require_somewhere(Permission::MembersManage)?;
    if principal.organization == OPERATOR {
        principal.require_permission(Permission::MembersManage, None, None)?;
        return Ok(Json(app.db.users().await?).into_response());
    }
    let members = app.db.members(&principal.organization).await?;
    let members = members.into_iter().map(|person| Member { person, groups: [] });
    Ok(Json(members.collect::<Vec<_>>()).into_response())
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
    if username.chars().count() > LONGEST_NAME {
        return Err(Error::Invalid(Message::ValueNotStorable));
    }
    let hash = hash_password(&body.password)?;
    let mut tx = app.db.begin().await?;
    // First, and without the lock of the organization: these changes reach into the projects,
    // which others lock before it.
    principal.still_permitted(&mut *tx, Role::Admin.permissions(), None, None).await?;
    let id = Uuid::new_v4();
    let user = UserToInsert {
        id,
        username: &username,
        display_name: &body.display_name,
        password_hash: &hash,
    };
    tx.insert_user(&user).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "user.create",
        target: &username,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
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
    limits::lock(&mut *tx, &principal.organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::MembersManage, None, None).await?;
    tx.update_user(id, body.disabled, hash.as_deref()).await?;
    let person = tx.person(id).await?;
    if hash.is_some() && person.provider != "local" {
        return Err(Error::Invalid(Message::PasswordInDirectory));
    }
    if hash.is_some() || body.disabled == Some(true) {
        tx.end_sessions_of(id).await?;
    }
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "user.update",
        target: &person.username,
        after: Some(json!({ "disabled": body.disabled, "password_changed": hash.is_some() })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn bindings(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<RoleBinding>>> {
    principal.require_somewhere(Permission::MembersManage)?;
    let mut all = app.db.role_bindings(&principal.organization).await?;
    // Those who manage a project see the roles within their reach.
    all.retain(|b| {
        let (project, environment) = (b.role.project.as_deref(), b.role.environment.as_deref());
        principal.permits(Permission::MembersManage, project, environment)
    });
    Ok(Json(all))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewBinding {
    /// Either a user or a group.
    user_id: Option<Uuid>,
    /// Name of a directory group, for Active Directory the `sAMAccountName`.
    group_name: Option<String>,
    /// A role of the program. Either this or `custom_role`.
    role: Option<Role>,
    /// The name of a role that the organization has defined, see `/custom-roles`.
    custom_role: Option<String>,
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
    let (project, environment) = (body.project.as_deref(), body.environment.as_deref());
    principal.require_permission(Permission::MembersManage, project, environment)?;
    if body.role.is_some() == body.custom_role.is_some() {
        let detail = "give exactly one of role and custom_role".into();
        return Err(Error::Invalid(Message::InvalidBody { detail }));
    }
    // Nobody gives more than they have.
    if let Some(role) = body.role {
        principal.require_to_give(role.permissions(), project, environment)?;
    }
    let group = body.group_name.map(|g| g.trim().to_lowercase()).filter(|g| !g.is_empty());
    if body.user_id.is_some() == group.is_some() {
        return Err(Error::Invalid(Message::UserOrGroupRequired));
    }
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, body.project.as_deref()).await?;
    principal.still_permitted(&mut *tx, Permission::MembersManage, project, environment).await?;
    if principal.organization != OPERATOR {
        // Others join with an invitation. This also keeps their names private.
        let member = match body.user_id {
            Some(person) => tx.is_member(&principal.organization, person).await?,
            None => false,
        };
        if !member {
            return Err(Error::NotFound(Message::ItemNotFound));
        }
    }
    let given = match (&body.custom_role, body.role) {
        (Some(custom), _) => {
            let defined = tx.defined_roles(&principal.organization).await?;
            let found = defined.into_iter().find(|role| &role.name == custom);
            let found = found.ok_or(Error::NotFound(Message::ItemNotFound))?;
            let given = permissions_of(found.permissions)?;
            principal.require_to_give(given, project, environment)?;
            principal.still_permitted(&mut *tx, given, project, environment).await?;
            custom_role_key(custom)
        }
        (None, Some(role)) => {
            principal.still_permitted(&mut *tx, role.permissions(), project, environment).await?;
            name(role)?
        }
        (None, None) => unreachable!("one of them is given, see above"),
    };
    let role = NewRole {
        organization: &principal.organization,
        user_id: body.user_id,
        group_name: group.as_deref(),
        role: &given,
        project: body.project.as_deref(),
        environment: body.environment.as_deref(),
    };
    let row = serde_json::to_value(tx.insert_role(&role).await?)?;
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
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(created(row))
}

pub async fn delete_binding(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_somewhere(Permission::MembersManage)?;
    let mut tx = app.db.begin().await?;
    // Otherwise two administrators could remove each other at the same moment.
    limits::lock(&mut *tx, &principal.organization, None).await?;
    let before = tx.role(&principal.organization, id).await?;
    let (project, environment) = (before.project.as_deref(), before.environment.as_deref());
    // Not the roles of those who have more than the caller, or in places beyond their reach.
    if !principal.permits(Permission::MembersManage, project, environment) {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    let given = match before.role.strip_prefix("c:") {
        Some(custom) => {
            let defined = tx.defined_roles(&principal.organization).await?;
            let found = defined.into_iter().find(|role| role.name == custom);
            found.map_or(Ok(Permissions::NONE), |role| permissions_of(role.permissions))?
        }
        None => serde_json::from_value::<Role>(before.role.clone().into())?.permissions(),
    };
    principal.require_to_give(given, project, environment)?;
    principal.still_permitted(&mut *tx, Permission::MembersManage, project, environment).await?;
    principal.still_permitted(&mut *tx, given, project, environment).await?;
    tx.delete_role(id).await?;
    if tx.count_administrators(&principal.organization).await? == 0 {
        return Err(Error::Conflict(Message::LastAdministrator));
    }
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "role_binding.delete",
        project: before.project.as_deref(),
        environment: before.environment.as_deref(),
        target: &id.to_string(),
        before: Some(serde_json::to_value(&before)?),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Those who manage tokens see and revoke those in their reach, others only their own.
pub async fn tokens(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<TokenRecord>>> {
    // The list of a leaked token of a small role does not show the other tokens.
    if principal.id.starts_with("token:") {
        principal.require_permission(Permission::TokensManage, None, None)?;
    }
    if principal.grants.is_empty() {
        return Err(Error::Forbidden(Message::RoleRequired { role: Message::RoleViewer.into() }));
    }
    let mut tokens = app.db.tokens(&principal.organization).await?;
    tokens.retain(|t| {
        let own = t.owner.is_some() && t.owner == principal.person;
        own || principal.permits(
            Permission::TokensManage,
            t.project.as_deref(),
            t.environment.as_deref(),
        )
    });
    Ok(Json(tokens))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewToken {
    name: String,
    role: Role,
    /// Fewer than those of the role, to give a token only what it needs. Those that the role does
    /// not have are left out. Omit for all of them.
    permissions: Option<Vec<Permission>>,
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
    let (project, environment) = (body.project.as_deref(), body.environment.as_deref());
    // Everybody may create tokens for themselves, with at most their own permissions in the scope.
    principal.require(Role::Viewer, project, environment)?;
    let wanted = match &body.permissions {
        Some(list) => body.role.permissions().intersect(Permissions::of(list)),
        None => body.role.permissions(),
    };
    principal.require_to_give(wanted, project, environment)?;
    // A token of a small role that leaked does not make others: only administrator tokens do,
    // as before.
    if principal.id.starts_with("token:") {
        principal.require(Role::Admin, None, None)?;
    }
    // The new one would not have a known person either.
    let owner = principal.person.as_deref().ok_or(Error::Forbidden(Message::PersonUnknown))?;
    let token = secret("bft_");
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, project).await?;
    // Whoever was removed meanwhile must not leave a token that works again with a new role.
    principal.still_permitted(&mut *tx, wanted, project, environment).await?;
    // The role is the largest without more than these permissions: a version that does not
    // know them must not give more.
    let stored = if body.permissions.is_some() { wanted.largest_role_within() } else { body.role };
    let list = body.permissions.is_some().then(|| serde_json::to_value(wanted)).transpose()?;
    let id = Uuid::new_v4();
    let row = TokenToInsert {
        id,
        organization: &principal.organization,
        name: &body.name,
        hash: &sha256(&token),
        hint: &hint(&token),
        role: &name(stored)?,
        project,
        environment,
        created_by: &principal.name,
        owner: Some(owner),
        expires_in_days: body.expires_in_days,
        permissions: list.as_ref(),
    };
    tx.insert_token(&row).await?;
    limits::in_organization(&mut *tx, &principal.organization, Limit::Tokens).await?;
    // Otherwise one member could use up the tokens of the whole organization.
    if !principal.permits(Permission::TokensManage, None, None)
        && tx.count_tokens_of(&principal.organization, owner).await? > TOKENS_PER_PERSON
    {
        return Err(limits::reached(TOKENS_PER_PERSON));
    }
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "token.create",
        project,
        environment,
        target: &body.name,
        after: Some(json!({ "role": stored, "permissions": wanted })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id, "token": token })))
}

pub async fn delete_token(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    // As with creating them: a leaked token of a small role does not end the others.
    if principal.id.starts_with("token:") {
        principal.require_permission(Permission::TokensManage, None, None)?;
    }
    if principal.grants.is_empty() {
        return Err(Error::Forbidden(Message::RoleRequired { role: Message::RoleViewer.into() }));
    }
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, None).await?;
    let token = tx.token(&principal.organization, id).await?;
    let (project, environment) = (token.project.as_deref(), token.environment.as_deref());
    if principal.permits(Permission::TokensManage, project, environment) {
        principal.still_permitted(&mut *tx, Permission::TokensManage, project, environment).await?;
    } else if token.owner.is_none() || token.owner != principal.person {
        // Others do not learn that it exists.
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    tx.delete_token(id).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "token.revoke",
        project: token.project.as_deref(),
        environment: token.environment.as_deref(),
        target: &token.name,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
